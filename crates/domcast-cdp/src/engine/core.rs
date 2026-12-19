use super::boot::{
    INTERACTION_BINDING, INTERACTION_JS, ISOLATED_WORLD, OBJECT_GROUP, READ_ADOPTED_SHEET_FN,
    READ_CANVAS_FN, READ_FIELD_FN, READ_OWNED_SHEET_FN, READ_SCROLL_FN,
};
use super::mirror::{Mirror, SerializeCtx};
use super::sink::{ArchiveSink, EventSink};
use crate::assets::{absolutize_css_urls, decode_data_url, infer_mime};
use base64::Engine;
use domcast_format::{
    ColorScheme, CssEvent, CssOp, DcastEvent, DcastMeta, DomNode, EventPayload, FrameSnapshot, InpEvent, InputState, KfEvent,
    LogEvent, LogLevel, MarkEvent, MarkerEntry, MutAdd, MutEvent, NavEvent, NavKind, NetEvent,
    PageEntry, PtrEvent, PtrKind, ScrEvent, SelEvent, TopLayerKind, TopLayerState, Viewport,
    VpEvent,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Synthetic event a transport emits when it dropped CDP events (e.g. a lagging channel): the
/// engine re-snapshots the document and continues with a fresh keyframe.
pub const RESYNC_EVENT: &str = "Domcast.resync";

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
    pub rolling_ms: Option<u64>,
    pub keyframe_interval_ms: u64,
    pub canvas_fps: u32,
    pub headless: bool,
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
            rolling_ms: None,
            keyframe_interval_ms: 5000,
            canvas_fps: 5,
            headless: true,
        }
    }
}

/// What an interaction-handle resolution is for.
#[derive(Debug, Clone, PartialEq)]
pub enum Purpose {
    Input,
    Scroll,
    Focus,
    SelAnchor { ao: usize, fo: usize, focus_handle: u64 },
    SelFocus { anchor: u32, ao: usize, fo: usize },
}

/// What the engine wants done with the result of a [`CdpCommand`].
#[derive(Debug, Clone, PartialEq)]
pub enum Followup {
    /// Result is not needed.
    Ignore,
    FrameTree,
    Document,
    Metrics,
    Snapshot,
    TopLayer,
    SheetObject { sheet: String, index: Option<usize> },
    SheetRules { sheet: String },
    SheetSource { sheet: String },
    ResponseBody { url: String, mime: Option<String>, res_type: String },
    ResourceTree,
    ResourceContent { url: String, mime: String, res_type: String },
    Cookies,
    UserAgent,
    Pointer { t: u64, k: PtrKind, x: f64, y: f64 },
    PointerBox { t: u64, event: Box<PtrEvent> },
    Take { t: u64, purpose: Purpose },
    Node { t: u64, purpose: Purpose, object_id: String },
    Field { t: u64, id: u32 },
    ElementScroll { t: u64, id: u32 },
    WindowScroll { t: u64 },
    ViewportSize { t: u64 },
    MarkTarget { t: u64, name: String, label: Option<String>, sel: Option<String>, data: Option<Value> },
    CanvasObject { id: u32 },
    CanvasData { id: u32 },
}

/// A CDP command the host must send through its transport, then feed the result back via
/// [`RecorderEngine::handle_response`].
#[derive(Debug, Clone)]
pub struct CdpCommand {
    pub method: String,
    pub params: Value,
    pub followup: Followup,
    /// A failure must abort the recording (otherwise it is ignored).
    pub required: bool,
}

impl CdpCommand {
    fn new(method: &str, params: Value, followup: Followup) -> Self {
        Self {
            method: method.to_string(),
            params,
            followup,
            required: false,
        }
    }

    fn required(mut self) -> Self {
        self.required = true;
        self
    }
}


#[derive(Debug, Clone)]
struct Sheet {
    num: u32,
    owner_backend: Option<u32>,
    constructed: bool,
    source_url: String,
    disabled: bool,
    text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum KfReason {
    NewDocument,
    Refresh,
}

struct NetPending {
    method: String,
    url: String,
    start: f64,
    status: u16,
}

/// Sans-IO engine-first recorder. Consumes CDP events and command results, emits CDP commands
/// and `.dcast` events. Holds a DOM mirror built only from `DOM.*` data; stylesheet text comes
/// from the CSS domain plus engine reads of `cssRules`; bytes from `Network`/`Page`.
/// No clock, runtime, network or filesystem: the host passes `now_ms` everywhere.
pub struct RecorderEngine<S: EventSink = ArchiveSink> {
    sink: S,
    opts: RecordOpts,
    created_at: String,
    epoch: u32,
    last_t: u64,
    /// Events produced before the first keyframe (only marks and traces are kept).
    pre_kf: Vec<DcastEvent>,
    last_emit_t: u64,
    pages: Vec<PageEntry>,
    markers: Vec<MarkerEntry>,

    mirror: Mirror,
    /// Next `DOM.getDocument` re-snapshots the same document (no navigation).
    resync: bool,
    /// `backendNodeId` of the document the current epoch's keyframes show. Chrome may send
    /// several `documentUpdated` per navigation; the same document is not a new page.
    kf_doc_backend: Option<u32>,
    /// Engine time of the first keyframe = timeline origin (t=0) of the built document.
    origin_t: Option<u64>,
    top_frame_id: Option<String>,
    iso_ctx: Option<i64>,
    nav_url: String,
    /// A keyframe exists for the current document; mutations may be emitted.
    kf_ready: bool,
    kf_count: u32,
    kf_inflight: Option<KfReason>,
    kf_queued: Option<KfReason>,
    kf_waiting: Option<(KfReason, u64)>,
    last_kf_t: u64,
    muts_since_kf: u32,
    pending_mut: Option<(u64, MutEvent)>,

    sheets: HashMap<String, Sheet>,
    sheet_by_owner: HashMap<u32, String>,
    adopters: HashMap<u32, Vec<String>>,
    sheets_reading: HashSet<String>,
    sheets_dirty: HashSet<String>,
    next_sheet_num: u32,

    inputs: BTreeMap<u32, InputState>,
    current_src: HashMap<u32, String>,
    el_scroll: BTreeMap<u32, (f64, f64)>,
    win_scroll: (f64, f64),
    measured_vp: Option<Viewport>,
    top_layer: Vec<TopLayerState>,
    focus: Option<u32>,
    last_ptr: (f64, f64),
    last_hover_probe: Option<u64>,

    canvas_hash: HashMap<u32, String>,
    canvas_inflight: usize,
    last_canvas_t: u64,
    last_release_t: u64,

    /// Asset keys already handed to the sink.
    captured: HashSet<String>,
    pending_requests: HashMap<String, (String, Option<String>, String)>,
    net: HashMap<String, NetPending>,
    user_agent: Option<String>,
    cookies: Option<String>,
}

struct Ctx<'a> {
    sheets: &'a HashMap<String, Sheet>,
    sheet_by_owner: &'a HashMap<u32, String>,
    adopters: &'a HashMap<u32, Vec<String>>,
    current_src: &'a HashMap<u32, String>,
    vp: Viewport,
}

impl SerializeCtx for Ctx<'_> {
    fn owned_sheet_css(&self, backend: u32) -> Option<String> {
        let sheet = self.sheets.get(self.sheet_by_owner.get(&backend)?)?;
        if sheet.disabled {
            return Some(String::new());
        }
        sheet.text.clone()
    }

    fn adopted_sheet_nums(&self, node_id: u32) -> Vec<u32> {
        self.adopters
            .get(&node_id)
            .map(|ids| ids.iter().filter_map(|s| self.sheets.get(s)).map(|s| s.num).collect())
            .unwrap_or_default()
    }

    fn current_src(&self, backend: u32) -> Option<String> {
        self.current_src.get(&backend).cloned()
    }

    fn frame_vp(&self) -> Viewport {
        self.vp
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
        Self {
            sink,
            nav_url: opts.url.clone().unwrap_or_default(),
            opts,
            created_at: created_at.into(),
            epoch: 0,
            last_t: 0,
            pre_kf: Vec::new(),
            last_emit_t: 0,
            pages: Vec::new(),
            markers: Vec::new(),
            mirror: Mirror::new(),
            resync: false,
            kf_doc_backend: None,
            origin_t: None,
            top_frame_id: None,
            iso_ctx: None,
            kf_ready: false,
            kf_count: 0,
            kf_inflight: None,
            kf_queued: None,
            kf_waiting: None,
            last_kf_t: 0,
            muts_since_kf: 0,
            pending_mut: None,
            sheets: HashMap::new(),
            sheet_by_owner: HashMap::new(),
            adopters: HashMap::new(),
            sheets_reading: HashSet::new(),
            sheets_dirty: HashSet::new(),
            next_sheet_num: 1,
            inputs: BTreeMap::new(),
            current_src: HashMap::new(),
            el_scroll: BTreeMap::new(),
            win_scroll: (0.0, 0.0),
            measured_vp: None,
            top_layer: Vec::new(),
            focus: None,
            last_ptr: (0.0, 0.0),
            last_hover_probe: None,
            canvas_hash: HashMap::new(),
            canvas_inflight: 0,
            last_canvas_t: 0,
            last_release_t: 0,
            captured: HashSet::new(),
            pending_requests: HashMap::new(),
            net: HashMap::new(),
            user_agent: None,
            cookies: None,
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

    /// Cookie header and user agent of the recorded page (after [`Self::finalize_commands`]),
    /// for a host-side fetch of assets the browser never reported.
    pub fn fetch_hints(&self) -> (Option<String>, Option<String>) {
        (self.cookies.clone(), self.user_agent.clone())
    }

    /// Enables the engine domains, applies emulation, installs the isolated-world interaction
    /// reporter and requests the document. Send in order, before [`Self::start_commands`].
    pub fn setup_commands(&self) -> Vec<CdpCommand> {
        let o = &self.opts;
        let mut cmds = vec![
            CdpCommand::new("Page.enable", json!({}), Followup::Ignore).required(),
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
        cmds.push(CdpCommand::new("Page.getFrameTree", json!({}), Followup::FrameTree));
        cmds.push(
            CdpCommand::new(
                "DOM.getDocument",
                json!({ "depth": -1, "pierce": true }),
                Followup::Document,
            )
            .required(),
        );
        cmds
    }

    /// Navigates to `opts.url` when set; otherwise the current document is recorded as is.
    pub fn start_commands(&self) -> Vec<CdpCommand> {
        self.opts
            .url
            .iter()
            .map(|url| {
                CdpCommand::new("Page.navigate", json!({ "url": url }), Followup::Ignore).required()
            })
            .collect()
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
        self.flush_mut();
        self.emit(DcastEvent::new(t, payload));
    }

    fn flush_mut(&mut self) {
        if let Some((t, m)) = self.pending_mut.take()
            && !m.is_empty()
        {
            self.muts_since_kf += 1;
            self.emit(DcastEvent::new(t, EventPayload::Mut(m)));
        }
    }

    /// Hands an event to the sink on the timeline clock (t=0 at the first keyframe,
    /// non-decreasing). Before the first keyframe only marks and traces are kept.
    fn emit(&mut self, mut ev: DcastEvent) {
        let origin = match self.origin_t {
            Some(o) => o,
            None if matches!(ev.payload, EventPayload::Kf(_)) => {
                self.origin_t = Some(ev.t);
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
        self.last_emit_t = ev.t;
        self.sink.on_event(ev);
    }

    fn emit_asset(&mut self, key: String, mime: &str, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        self.sink.on_asset(&key, mime, bytes);
        self.captured.insert(key);
    }

    /// Mutation batch for `now` (coalesces bursts within one 16 ms frame).
    fn batch(&mut self, now_ms: u64) -> &mut MutEvent {
        let t = self.stamp(now_ms);
        if self.pending_mut.as_ref().is_some_and(|(t0, _)| t > t0 + 16) {
            self.flush_mut();
        }
        let epoch = self.epoch;
        &mut self
            .pending_mut
            .get_or_insert_with(|| {
                (
                    t,
                    MutEvent {
                        epoch,
                        ..Default::default()
                    },
                )
            })
            .1
    }

    fn vp(&self) -> Viewport {
        if !self.opts.emulate
            && let Some(vp) = self.measured_vp
        {
            return vp;
        }
        Viewport {
            w: self.opts.viewport_w,
            h: self.opts.viewport_h,
            dpr: self.opts.dpr,
        }
    }

    fn serialize(&mut self, id: u32) -> Option<DomNode> {
        let ns = self
            .mirror
            .nodes
            .get(&id)
            .and_then(|n| n.parent)
            .and_then(|p| self.mirror.ns_of(p));
        let ctx = Ctx {
            sheets: &self.sheets,
            sheet_by_owner: &self.sheet_by_owner,
            adopters: &self.adopters,
            current_src: &self.current_src,
            vp: self.vp(),
        };
        self.mirror.serialize(id, &ctx, ns)
    }

    fn owner_css(&mut self, id: u32) -> String {
        let ctx = Ctx {
            sheets: &self.sheets,
            sheet_by_owner: &self.sheet_by_owner,
            adopters: &self.adopters,
            current_src: &self.current_src,
            vp: self.vp(),
        };
        self.mirror.css_for_owner(id, &ctx)
    }

    /// Re-emits a `<style>`/`<link>` owner's CSS text after its sheet or light DOM changed.
    fn owner_changed(&mut self, owner: u32, now_ms: u64) {
        if !self.kf_ready || !self.mirror.nodes.contains_key(&owner) {
            return;
        }
        let css = self.owner_css(owner);
        let text_id = self.mirror.css_text_id(owner);
        let batch = self.batch(now_ms);
        batch.txt.retain(|(id, _)| *id != text_id);
        batch.txt.push((text_id, css));
    }

    fn request_children(ids: Vec<u32>) -> Vec<CdpCommand> {
        ids.into_iter()
            .map(|id| {
                CdpCommand::new(
                    "DOM.requestChildNodes",
                    json!({ "nodeId": id, "depth": -1, "pierce": true }),
                    Followup::Ignore,
                )
            })
            .collect()
    }

    /// Consumes one page-scoped CDP event; returns follow-up commands to send.
    pub fn handle_event(&mut self, method: &str, p: &Value, now_ms: u64) -> Vec<CdpCommand> {
        match method {
            "DOM.documentUpdated" | RESYNC_EVENT => {
                self.resync = method == RESYNC_EVENT && self.kf_count > 0;
                self.flush_mut();
                self.mirror.clear();
                self.kf_ready = false;
                self.inputs.clear();
                self.el_scroll.clear();
                self.adopters.clear();
                self.top_layer.clear();
                self.focus = None;
                vec![CdpCommand::new(
                    "DOM.getDocument",
                    json!({ "depth": -1, "pierce": true }),
                    Followup::Document,
                )]
            }
            "DOM.setChildNodes" => {
                let parent = u32_at(p, "/parentId");
                let nodes = p.get("nodes").and_then(|n| n.as_array()).cloned().unwrap_or_default();
                let mut incomplete = Vec::new();
                let (removed, added) = self.mirror.set_children(parent, &nodes, &mut incomplete);
                if self.mirror.is_css_owner(parent) {
                    self.owner_changed(parent, now_ms);
                } else if self.kf_ready && !self.mirror.hides_children(parent) {
                    let mut adds = Vec::new();
                    let mut prev = None;
                    for id in &added {
                        if let Some(n) = self.serialize(*id) {
                            adds.push(MutAdd { p: parent, prev, n });
                        }
                        prev = Some(*id);
                    }
                    let batch = self.batch(now_ms);
                    batch.rem.extend(removed);
                    batch.add.extend(adds);
                }
                Self::request_children(incomplete)
            }
            "DOM.childNodeInserted" => {
                let parent = u32_at(p, "/parentNodeId");
                let prev = u32_at(p, "/previousNodeId");
                let Some(node) = p.get("node") else {
                    return Vec::new();
                };
                let mut incomplete = Vec::new();
                let Some(id) = self.mirror.insert(parent, prev, node, &mut incomplete) else {
                    return Vec::new();
                };
                if self.mirror.is_css_owner(parent) {
                    self.owner_changed(parent, now_ms);
                } else if self.kf_ready
                    && !self.mirror.hides_children(parent)
                    && let Some(n) = self.serialize(id)
                {
                    let prev = self.mirror.prev_sibling(id);
                    self.batch(now_ms).add.push(MutAdd { p: parent, prev, n });
                }
                Self::request_children(incomplete)
            }
            "DOM.childNodeRemoved" => {
                let parent = u32_at(p, "/parentNodeId");
                let id = u32_at(p, "/nodeId");
                let hidden = self.mirror.hides_children(parent);
                if self.mirror.remove(id) {
                    if self.mirror.is_css_owner(parent) {
                        self.owner_changed(parent, now_ms);
                    } else if self.kf_ready && !hidden {
                        self.inputs.remove(&id);
                        self.batch(now_ms).rem.push(id);
                    }
                }
                Vec::new()
            }
            "DOM.attributeModified" | "DOM.attributeRemoved" => {
                let id = u32_at(p, "/nodeId");
                let name = str_at(p, "/name");
                let value = p.get("value").and_then(|v| v.as_str()).map(|s| s.to_string());
                let was_owner = self.mirror.is_css_owner(id);
                if !self.mirror.set_attr(id, &name, value.as_deref()) {
                    return Vec::new();
                }
                let lower = name.to_ascii_lowercase();
                if self.mirror.tag(id).is_some_and(|t| t.eq_ignore_ascii_case("img"))
                    && matches!(lower.as_str(), "src" | "srcset" | "sizes")
                    && let Some(b) = self.mirror.nodes.get(&id).map(|n| n.backend)
                {
                    self.current_src.remove(&b);
                }
                if !self.kf_ready {
                    return Vec::new();
                }
                let is_owner = self.mirror.is_css_owner(id);
                if was_owner != is_owner {
                    // `<link rel>` flipped between stylesheet and not: re-add the element.
                    self.replace_node(id, now_ms);
                } else if !is_owner || matches!(lower.as_str(), "media" | "id" | "title" | "nonce") {
                    self.batch(now_ms).attr.push((id, name, value));
                }
                Vec::new()
            }
            "DOM.characterDataModified" => {
                let id = u32_at(p, "/nodeId");
                let text = str_at(p, "/characterData");
                if !self.mirror.set_text(id, &text) {
                    return Vec::new();
                }
                let parent = self.mirror.nodes.get(&id).and_then(|n| n.parent);
                if let Some(parent) = parent
                    && self.mirror.is_css_owner(parent)
                {
                    self.owner_changed(parent, now_ms);
                } else if self.kf_ready {
                    self.batch(now_ms).txt.push((id, text));
                }
                Vec::new()
            }
            "DOM.shadowRootPushed" => {
                let host = u32_at(p, "/hostId");
                let mut incomplete = Vec::new();
                if let Some(root) = p.get("root")
                    && let Some(id) = self.mirror.push_shadow(host, root, &mut incomplete)
                    && self.kf_ready
                    && let Some(n) = self.serialize(id)
                {
                    self.batch(now_ms).add.push(MutAdd { p: host, prev: None, n });
                }
                Self::request_children(incomplete)
            }
            "DOM.shadowRootPopped" => {
                let id = u32_at(p, "/rootId");
                if self.mirror.remove(id) && self.kf_ready {
                    self.batch(now_ms).rem.push(id);
                }
                Vec::new()
            }
            "DOM.childNodeCountUpdated" => {
                let id = u32_at(p, "/nodeId");
                let count = p.get("childNodeCount").and_then(|c| c.as_u64()).unwrap_or(0) as usize;
                match self.mirror.nodes.get(&id) {
                    Some(n) if count > n.children.len() => Self::request_children(vec![id]),
                    _ => Vec::new(),
                }
            }
            "DOM.adoptedStyleSheetsModified" => {
                let id = u32_at(p, "/nodeId");
                let ids: Vec<String> = p
                    .get("adoptedStyleSheets")
                    .and_then(|a| a.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s.as_str().map(|s| s.to_string()))
                    .collect();
                self.adopters.insert(id, ids.clone());
                let mut cmds = Vec::new();
                for sid in ids {
                    self.ensure_sheet(&sid, None, true, "", false);
                    cmds.extend(self.read_sheet(&sid));
                }
                // The player can only introduce new constructed sheets through a keyframe.
                cmds.extend(self.request_kf(KfReason::Refresh));
                cmds
            }
            "DOM.topLayerElementsUpdated" => vec![CdpCommand::new(
                "DOM.getTopLayerElements",
                json!({}),
                Followup::TopLayer,
            )],
            "CSS.styleSheetAdded" => {
                let h = p.get("header").cloned().unwrap_or(Value::Null);
                if h.get("origin").and_then(|o| o.as_str()) != Some("regular") {
                    return Vec::new();
                }
                let sid = str_at(&h, "/styleSheetId");
                let owner = h.get("ownerNode").and_then(|o| o.as_u64()).map(|o| o as u32);
                let constructed = h.get("isConstructed").and_then(|b| b.as_bool()).unwrap_or(false);
                let disabled = h.get("disabled").and_then(|b| b.as_bool()).unwrap_or(false);
                self.ensure_sheet(&sid, owner, constructed, &str_at(&h, "/sourceURL"), disabled);
                self.read_sheet(&sid)
            }
            "CSS.styleSheetChanged" => self.read_sheet(&str_at(p, "/styleSheetId")),
            "CSS.styleSheetRemoved" => {
                let sid = str_at(p, "/styleSheetId");
                if let Some(sheet) = self.sheets.remove(&sid)
                    && let Some(b) = sheet.owner_backend
                {
                    if self.sheet_by_owner.get(&b) == Some(&sid) {
                        self.sheet_by_owner.remove(&b);
                    }
                    if let Some(id) = self.mirror.by_backend.get(&b).copied() {
                        self.owner_changed(id, now_ms);
                    }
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
                self.push(t, EventPayload::Log(LogEvent { lvl, text }));
                Vec::new()
            }
            "Runtime.exceptionThrown" if self.opts.trace => {
                let d = p.get("exceptionDetails").cloned().unwrap_or(Value::Null);
                let mut text = str_at(&d, "/exception/description");
                if text.is_empty() {
                    text = str_at(&d, "/text");
                }
                let t = self.stamp(now_ms);
                self.push(t, EventPayload::Log(LogEvent { lvl: LogLevel::Error, text }));
                Vec::new()
            }
            "Network.requestWillBeSent" => {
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
                if !req_id.is_empty() && is_http(&url) {
                    let mime = p
                        .pointer("/response/mimeType")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    self.pending_requests
                        .insert(req_id, (url, mime, str_at(p, "/type")));
                }
                Vec::new()
            }
            "Network.loadingFinished" | "Network.loadingFailed" => {
                let req_id = str_at(p, "/requestId");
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
                        }),
                    );
                }
                let entry = self.pending_requests.remove(&req_id);
                match entry {
                    Some((url, mime, res_type))
                        if method == "Network.loadingFinished" && !is_non_asset_type(&res_type) =>
                    {
                        vec![CdpCommand::new(
                            "Network.getResponseBody",
                            json!({ "requestId": req_id }),
                            Followup::ResponseBody { url, mime, res_type },
                        )]
                    }
                    _ => Vec::new(),
                }
            }
            "Page.frameNavigated" => {
                if p.pointer("/frame/parentId").is_none() {
                    self.top_frame_id = Some(str_at(p, "/frame/id"));
                    self.nav_url = str_at(p, "/frame/url");
                }
                Vec::new()
            }
            "Page.navigatedWithinDocument" => {
                if self.top_frame_id.as_deref() == Some(str_at(p, "/frameId").as_str()) && self.kf_ready {
                    let url = str_at(p, "/url");
                    self.nav_url = url.clone();
                    let t = self.stamp(now_ms);
                    let title = self.mirror.title();
                    let epoch = self.epoch;
                    self.push(t, EventPayload::Nav(NavEvent { epoch, url, title, kind: NavKind::Spa }));
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn replace_node(&mut self, id: u32, now_ms: u64) {
        let parent = self.mirror.nodes.get(&id).and_then(|n| n.parent);
        let prev = self.mirror.prev_sibling(id);
        if let (Some(parent), Some(n)) = (parent, self.serialize(id)) {
            let batch = self.batch(now_ms);
            batch.rem.push(id);
            batch.add.push(MutAdd { p: parent, prev, n });
        }
    }

    fn ensure_sheet(&mut self, sid: &str, owner: Option<u32>, constructed: bool, source_url: &str, disabled: bool) {
        if sid.is_empty() {
            return;
        }
        if !self.sheets.contains_key(sid) {
            let num = self.next_sheet_num;
            self.next_sheet_num += 1;
            self.sheets.insert(
                sid.to_string(),
                Sheet {
                    num,
                    owner_backend: owner,
                    constructed,
                    source_url: source_url.to_string(),
                    disabled,
                    text: None,
                },
            );
        } else if let Some(s) = self.sheets.get_mut(sid) {
            if owner.is_some() {
                s.owner_backend = owner;
            }
            if !source_url.is_empty() {
                s.source_url = source_url.to_string();
            }
            s.disabled = disabled;
        }
        if let Some(b) = owner {
            self.sheet_by_owner.insert(b, sid.to_string());
        }
    }

    /// Reads a sheet's live CSSOM through the isolated world (coalesced per sheet).
    fn read_sheet(&mut self, sid: &str) -> Vec<CdpCommand> {
        let Some(sheet) = self.sheets.get(sid) else {
            return Vec::new();
        };
        if self.sheets_reading.contains(sid) {
            self.sheets_dirty.insert(sid.to_string());
            return Vec::new();
        }
        self.sheets_reading.insert(sid.to_string());
        let mut params = if let Some(b) = sheet.owner_backend {
            json!({ "backendNodeId": b, "objectGroup": OBJECT_GROUP })
        } else if sheet.constructed {
            let adopter = self.adopters.iter().find_map(|(node, ids)| {
                ids.iter().position(|s| s == sid).map(|i| (*node, i))
            });
            match adopter {
                Some((node, i)) => {
                    let mut params = json!({ "nodeId": node, "objectGroup": OBJECT_GROUP });
                    if let Some(ctx) = self.iso_ctx {
                        params["executionContextId"] = json!(ctx);
                    }
                    return vec![CdpCommand::new(
                        "DOM.resolveNode",
                        params,
                        Followup::SheetObject { sheet: sid.to_string(), index: Some(i) },
                    )];
                }
                None => return vec![self.sheet_source_cmd(sid)],
            }
        } else {
            return vec![self.sheet_source_cmd(sid)];
        };
        if let Some(ctx) = self.iso_ctx {
            params["executionContextId"] = json!(ctx);
        }
        vec![CdpCommand::new(
            "DOM.resolveNode",
            params,
            Followup::SheetObject { sheet: sid.to_string(), index: None },
        )]
    }

    fn sheet_source_cmd(&self, sid: &str) -> CdpCommand {
        CdpCommand::new(
            "CSS.getStyleSheetText",
            json!({ "styleSheetId": sid }),
            Followup::SheetSource { sheet: sid.to_string() },
        )
    }

    /// Stylesheets of the current document still being read or not yet announced/loaded
    /// (`<link rel=stylesheet>` without CSS text). A document's first keyframe waits for them.
    fn sheets_pending(&self) -> bool {
        if !self.sheets_reading.is_empty() {
            return true;
        }
        self.mirror.elements_by_tag("link").into_iter().any(|id| {
            self.mirror.is_css_owner(id)
                && self
                    .mirror
                    .nodes
                    .get(&id)
                    .and_then(|n| self.sheet_by_owner.get(&n.backend))
                    .and_then(|sid| self.sheets.get(sid))
                    .is_none_or(|s| s.text.is_none())
        })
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
        if let Some(sheet) = self.sheets.get(sid).cloned()
            && changed
            && self.kf_ready
        {
            if let Some(b) = sheet.owner_backend {
                if let Some(id) = self.mirror.by_backend.get(&b).copied() {
                    self.owner_changed(id, now_ms);
                }
            } else if sheet.constructed && self.adopters.values().any(|ids| ids.iter().any(|s| s == sid)) {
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
                    }),
                );
            }
        }
        let mut cmds = Vec::new();
        if self.sheets_dirty.remove(sid) {
            cmds.extend(self.read_sheet(sid));
        }
        if self.kf_waiting.is_some()
            && !self.sheets_pending()
            && let Some((reason, _)) = self.kf_waiting.take()
        {
            cmds.extend(self.emit_kf(reason, now_ms));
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
                let probe = kind != PtrKind::Move
                    || self.last_hover_probe.is_none_or(|last| t >= last + 50);
                if !probe {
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
                        }),
                    );
                    return Vec::new();
                }
                self.last_hover_probe = Some(t);
                vec![CdpCommand::new(
                    "DOM.getNodeForLocation",
                    json!({
                        "x": x.round() as i64,
                        "y": y.round() as i64,
                        "includeUserAgentShadowDOM": false,
                        "ignorePointerEventsNone": true,
                    }),
                    Followup::Pointer { t, k: kind, x, y },
                )]
            }
            "s" => match handle("s") {
                0 => vec![CdpCommand::new("Page.getLayoutMetrics", json!({}), Followup::WindowScroll { t })],
                h => self.take(h, t, Purpose::Scroll),
            },
            "i" => self.take(handle("s"), t, Purpose::Input),
            "f" => match handle("s") {
                0 => {
                    self.focus = None;
                    Vec::new()
                }
                h => self.take(h, t, Purpose::Focus),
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
            "v" => vec![CdpCommand::new("Page.getLayoutMetrics", json!({}), Followup::ViewportSize { t })],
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
        if let (Some(sel), Some(root)) = (sel, self.mirror.root) {
            return (
                t,
                Some(CdpCommand::new(
                    "DOM.querySelector",
                    json!({ "nodeId": root, "selector": sel }),
                    Followup::MarkTarget {
                        t,
                        name: name.to_string(),
                        label: label.map(|s| s.to_string()),
                        sel: Some(sel.to_string()),
                        data,
                    },
                )),
            );
        }
        self.record_mark(t, name.to_string(), label.map(|s| s.to_string()), sel.map(|s| s.to_string()), None, data);
        (t, None)
    }

    fn record_mark(&mut self, t: u64, name: String, label: Option<String>, sel: Option<String>, id: Option<u32>, data: Option<Value>) {
        self.markers.push(MarkerEntry {
            t,
            name: name.clone(),
            label: label.clone(),
            target_id: id,
            data: data.clone(),
        });
        self.push(t, EventPayload::Mark(MarkEvent { name, label, id, sel, data }));
    }

    fn request_kf(&mut self, reason: KfReason) -> Vec<CdpCommand> {
        if self.mirror.root.is_none() {
            return Vec::new();
        }
        if self.kf_inflight.is_some() || self.kf_waiting.is_some() {
            if self.kf_queued != Some(KfReason::NewDocument) {
                self.kf_queued = Some(reason);
            }
            return Vec::new();
        }
        self.kf_inflight = Some(reason);
        vec![
            CdpCommand::new("Page.getLayoutMetrics", json!({}), Followup::Metrics),
            CdpCommand::new(
                "DOMSnapshot.captureSnapshot",
                json!({ "computedStyles": [], "includeDOMRects": false }),
                Followup::Snapshot,
            ),
        ]
    }

    fn emit_kf(&mut self, reason: KfReason, now_ms: u64) -> Vec<CdpCommand> {
        let Some(root) = self.mirror.root else {
            return Vec::new();
        };
        self.flush_mut();
        let t = self.stamp(now_ms);
        let url = self.mirror.document_url();
        let title = self.mirror.title();
        if reason == KfReason::NewDocument {
            self.kf_doc_backend = self.mirror.nodes.get(&root).map(|n| n.backend);
            if self.kf_count > 0 {
                self.epoch += 1;
                let epoch = self.epoch;
                self.push(
                    t,
                    EventPayload::Nav(NavEvent {
                        epoch,
                        url: url.clone(),
                        title: title.clone(),
                        kind: NavKind::Load,
                    }),
                );
            }
            self.pages.push(PageEntry {
                t,
                url: url.clone(),
                title: title.clone(),
                epoch: self.epoch,
            });
        }
        let Some(tree) = self.serialize(root) else {
            return Vec::new();
        };
        let mut adopted_nums: Vec<String> = self.adopters.values().flatten().cloned().collect();
        adopted_nums.sort();
        adopted_nums.dedup();
        let mut sheets: Vec<domcast_format::StyleSheetRecord> = adopted_nums
            .iter()
            .filter_map(|sid| self.sheets.get(sid))
            .map(|s| domcast_format::StyleSheetRecord {
                id: s.num,
                css: s.text.clone().unwrap_or_default(),
                media: None,
                disabled: s.disabled.then_some(true),
                adopted: Some(true),
            })
            .collect();
        sheets.sort_by_key(|s| s.id);
        let doc_adopted = self
            .adopters
            .get(&root)
            .map(|ids| ids.iter().filter_map(|s| self.sheets.get(s)).map(|s| s.num).collect())
            .unwrap_or_default();
        let frame = FrameSnapshot {
            url,
            title,
            vp: self.vp(),
            color_scheme: Some(self.opts.color_scheme),
            scroll: [self.win_scroll.0, self.win_scroll.1],
            sheets,
            adopted_sheets: doc_adopted,
            tree,
            inputs: self.inputs.values().cloned().collect(),
            top_layer: self.top_layer.clone(),
        };
        let epoch = self.epoch;
        self.push(t, EventPayload::Kf(KfEvent { epoch, frame }));
        // Element scroll offsets are not part of a frame snapshot; replay them after it.
        let scrolls: Vec<(u32, (f64, f64))> = self.el_scroll.iter().map(|(k, v)| (*k, *v)).collect();
        for (id, (x, y)) in scrolls {
            self.push(t, EventPayload::Scr(ScrEvent { epoch, id, x, y }));
        }
        self.kf_count += 1;
        self.kf_ready = true;
        self.last_kf_t = t;
        self.muts_since_kf = 0;
        match self.kf_queued.take() {
            Some(r) => self.request_kf(r),
            None => Vec::new(),
        }
    }

    /// Periodic work: mutation flush, periodic keyframes, canvas snapshots. Call every
    /// ~100-250 ms from the host.
    pub fn tick(&mut self, now_ms: u64) -> Vec<CdpCommand> {
        let mut cmds = Vec::new();
        if self.pending_mut.as_ref().is_some_and(|(t0, _)| now_ms > t0 + 16) {
            self.flush_mut();
        }
        if let Some((reason, since)) = self.kf_waiting
            && now_ms >= since + 1500
        {
            self.kf_waiting = None;
            cmds.extend(self.emit_kf(reason, now_ms));
        }
        if self.kf_ready
            && self.kf_inflight.is_none()
            && (now_ms >= self.last_kf_t + self.opts.keyframe_interval_ms.max(500) || self.muts_since_kf >= 500)
        {
            cmds.extend(self.request_kf(KfReason::Refresh));
        }
        if self.opts.canvas_fps > 0
            && self.kf_ready
            && self.canvas_inflight == 0
            && now_ms >= self.last_canvas_t + 1000 / u64::from(self.opts.canvas_fps)
        {
            self.last_canvas_t = now_ms;
            for id in self.mirror.elements_by_tag("canvas").into_iter().take(16) {
                let mut params = json!({ "nodeId": id, "objectGroup": OBJECT_GROUP });
                if let Some(ctx) = self.iso_ctx {
                    params["executionContextId"] = json!(ctx);
                }
                self.canvas_inflight += 1;
                cmds.push(CdpCommand::new("DOM.resolveNode", params, Followup::CanvasObject { id }));
            }
        }
        if now_ms >= self.last_release_t + 30_000 && self.canvas_inflight == 0 && self.sheets_reading.is_empty() {
            self.last_release_t = now_ms;
            cmds.push(CdpCommand::new(
                "Runtime.releaseObjectGroup",
                json!({ "objectGroup": OBJECT_GROUP }),
                Followup::Ignore,
            ));
        }
        cmds
    }

    /// Gathers what events cannot provide: cached resources, cookies and UA (for the host's
    /// optional fetch fallback).
    pub fn finalize_commands(&mut self) -> Vec<CdpCommand> {
        self.flush_mut();
        let mut ua = json!({ "expression": "navigator.userAgent", "returnByValue": true });
        if let Some(ctx) = self.iso_ctx {
            ua["contextId"] = json!(ctx);
        }
        vec![
            CdpCommand::new("Page.getResourceTree", json!({}), Followup::ResourceTree),
            CdpCommand::new("Network.getCookies", json!({}), Followup::Cookies),
            CdpCommand::new("Runtime.evaluate", ua, Followup::UserAgent),
        ]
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
            Followup::Document => {
                let Ok(r) = result else { return Vec::new() };
                let Some(root) = r.get("root") else { return Vec::new() };
                self.flush_mut();
                let incomplete = self.mirror.set_document(root);
                self.kf_ready = false;
                let mut cmds = Self::request_children(incomplete);
                let mut adopted = Vec::new();
                collect_adopted(root, &mut adopted);
                for (node, ids) in adopted {
                    for sid in &ids {
                        self.ensure_sheet(sid, None, true, "", false);
                    }
                    self.adopters.insert(node, ids);
                }
                let to_read: Vec<String> = self.adopters.values().flatten().cloned().collect();
                for sid in to_read {
                    cmds.extend(self.read_sheet(&sid));
                }
                let url = self.mirror.document_url();
                if url == "about:blank" && self.opts.url.is_some() && self.kf_count == 0 {
                    return cmds;
                }
                cmds.push(CdpCommand::new("DOM.getTopLayerElements", json!({}), Followup::TopLayer));
                let root_backend = self.mirror.root.and_then(|r| self.mirror.nodes.get(&r)).map(|n| n.backend);
                let same_doc = root_backend.is_some() && root_backend == self.kf_doc_backend;
                let reason = if std::mem::take(&mut self.resync) || same_doc {
                    KfReason::Refresh
                } else {
                    KfReason::NewDocument
                };
                self.kf_queued = None;
                if self.kf_inflight.is_some() {
                    self.kf_queued = Some(reason);
                } else {
                    self.kf_waiting = None;
                    cmds.extend(self.request_kf(reason));
                }
                cmds
            }
            Followup::Metrics => {
                if let Ok(r) = result {
                    self.apply_metrics(r);
                }
                Vec::new()
            }
            Followup::Snapshot => {
                if let Ok(r) = result {
                    self.apply_snapshot(r);
                }
                let reason = self.kf_inflight.take().unwrap_or(KfReason::Refresh);
                if reason == KfReason::NewDocument && self.sheets_pending() {
                    // Hold the first frame of a document until its stylesheets are read.
                    self.kf_waiting = Some((reason, now_ms));
                    return Vec::new();
                }
                self.emit_kf(reason, now_ms)
            }
            Followup::TopLayer => {
                let Ok(r) = result else { return Vec::new() };
                let top: Vec<TopLayerState> = r
                    .get("nodeIds")
                    .and_then(|n| n.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|n| n.as_u64())
                    .map(|id| id as u32)
                    .filter(|id| self.mirror.nodes.contains_key(id))
                    .map(|id| TopLayerState {
                        id,
                        kind: if self.mirror.tag(id).is_some_and(|t| t.eq_ignore_ascii_case("dialog")) {
                            TopLayerKind::DialogModal
                        } else {
                            TopLayerKind::Popover
                        },
                    })
                    .collect();
                if top != self.top_layer {
                    self.top_layer = top.clone();
                    if self.kf_ready {
                        self.batch(now_ms).top = Some(top);
                    }
                }
                Vec::new()
            }
            Followup::SheetObject { sheet, index } => {
                let object_id = result
                    .ok()
                    .and_then(|r| r.pointer("/object/objectId"))
                    .and_then(|o| o.as_str());
                match object_id {
                    Some(oid) => {
                        let (function, args) = match index {
                            Some(i) => (READ_ADOPTED_SHEET_FN, vec![json!(i)]),
                            None => (READ_OWNED_SHEET_FN, Vec::new()),
                        };
                        vec![Self::call_on(oid, function, args, Followup::SheetRules { sheet })]
                    }
                    None => vec![self.sheet_source_cmd(&sheet)],
                }
            }
            Followup::SheetRules { sheet } => {
                let value = result.ok().and_then(|r| r.pointer("/result/value")).cloned();
                match value.as_ref().and_then(|v| v.get("t")).and_then(|t| t.as_str()) {
                    Some(text) => {
                        let base = value
                            .as_ref()
                            .and_then(|v| v.get("b"))
                            .and_then(|b| b.as_str())
                            .unwrap_or("")
                            .to_string();
                        let css = absolutize_css_urls(text, &base);
                        self.sheet_text_done(&sheet, Some(css), now_ms)
                    }
                    // Cross-origin sheets hide cssRules; their network text is still exact.
                    None => vec![self.sheet_source_cmd(&sheet)],
                }
            }
            Followup::SheetSource { sheet } => {
                let text = result
                    .ok()
                    .and_then(|r| r.get("text"))
                    .and_then(|t| t.as_str())
                    .map(|t| t.to_string());
                let base = self
                    .sheets
                    .get(&sheet)
                    .map(|s| s.source_url.clone())
                    .filter(|u| is_http(u))
                    .unwrap_or_else(|| self.mirror.document_url());
                let css = text.map(|t| absolutize_css_urls(&t, &base));
                if let (Some(css), Some(s)) = (&css, self.sheets.get(&sheet))
                    && s.owner_backend.is_none()
                    && !s.constructed
                    && is_http(&s.source_url)
                {
                    // `@import`ed sheet: inlined into its importer at pack time.
                    let url = s.source_url.clone();
                    self.emit_asset(url, "text/css", css.clone().into_bytes());
                }
                self.sheet_text_done(&sheet, css, now_ms)
            }
            Followup::ResponseBody { url, mime, res_type } => {
                if let Ok(r) = result {
                    self.store_body(r, "body", url, mime.as_deref(), &res_type);
                }
                Vec::new()
            }
            Followup::ResourceTree => {
                let Ok(r) = result else { return Vec::new() };
                let mut resources = Vec::new();
                collect_frame_resources(&r["frameTree"], &mut resources);
                resources
                    .into_iter()
                    .filter(|(_, url, res_type, _)| {
                        is_http(url) && !is_non_asset_type(res_type) && !self.captured.contains(url)
                    })
                    .map(|(frame_id, url, res_type, mime)| {
                        CdpCommand::new(
                            "Page.getResourceContent",
                            json!({ "frameId": frame_id, "url": url }),
                            Followup::ResourceContent { url, mime, res_type },
                        )
                    })
                    .collect()
            }
            Followup::ResourceContent { url, mime, res_type } => {
                if let Ok(r) = result
                    && !self.captured.contains(&url)
                {
                    let mime = (!mime.is_empty()).then_some(mime);
                    self.store_body(r, "content", url, mime.as_deref(), &res_type);
                }
                Vec::new()
            }
            Followup::Cookies => {
                if let Ok(r) = result {
                    let pairs: Vec<String> = r
                        .get("cookies")
                        .and_then(|c| c.as_array())
                        .into_iter()
                        .flatten()
                        .filter_map(|c| {
                            Some(format!("{}={}", c.get("name")?.as_str()?, c.get("value")?.as_str()?))
                        })
                        .collect();
                    self.cookies = (!pairs.is_empty()).then(|| pairs.join("; "));
                }
                Vec::new()
            }
            Followup::UserAgent => {
                self.user_agent = result
                    .ok()
                    .and_then(|r| r.pointer("/result/value"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                Vec::new()
            }
            Followup::Pointer { t, k, x, y } => {
                let id = result
                    .ok()
                    .and_then(|r| r.get("backendNodeId"))
                    .and_then(|b| b.as_u64())
                    .and_then(|b| self.mirror.by_backend.get(&(b as u32)).copied());
                let detailed = matches!(k, PtrKind::Click | PtrKind::Down);
                let hover = id.map(|id| self.mirror.element_chain(id));
                let event = PtrEvent {
                    epoch: self.epoch,
                    k,
                    x,
                    y,
                    id,
                    sel: id.filter(|_| detailed).and_then(|id| self.mirror.selector_for(id)),
                    label: id.filter(|_| detailed).and_then(|id| self.mirror.label_for(id)),
                    hover,
                    focus: self.focus,
                    tx: None,
                    ty: None,
                };
                match id.and_then(|id| self.mirror.nodes.get(&id)).map(|n| n.backend) {
                    // The target's box gives the element-relative offset (tx/ty).
                    Some(backend) if backend != 0 => vec![CdpCommand::new(
                        "DOM.getBoxModel",
                        json!({ "backendNodeId": backend }),
                        Followup::PointerBox { t, event: Box::new(event) },
                    )],
                    _ => {
                        self.push(t, EventPayload::Ptr(event));
                        Vec::new()
                    }
                }
            }
            Followup::PointerBox { t, mut event } => {
                if let Some((tx, ty)) = result.ok().and_then(|r| box_fraction(r, event.x, event.y)) {
                    event.tx = Some(tx);
                    event.ty = Some(ty);
                }
                self.push(t, EventPayload::Ptr(*event));
                Vec::new()
            }
            Followup::Take { t, purpose } => {
                match result.ok().and_then(|r| r.pointer("/result/objectId")).and_then(|o| o.as_str()) {
                    Some(oid) => vec![CdpCommand::new(
                        "DOM.requestNode",
                        json!({ "objectId": oid }),
                        Followup::Node { t, purpose, object_id: oid.to_string() },
                    )],
                    None => Vec::new(),
                }
            }
            Followup::Node { t, purpose, object_id } => {
                let Some(id) = result
                    .ok()
                    .and_then(|r| r.get("nodeId"))
                    .and_then(|n| n.as_u64())
                    .map(|n| n as u32)
                    .filter(|id| self.mirror.nodes.contains_key(id))
                else {
                    return Vec::new();
                };
                match purpose {
                    Purpose::Input => vec![Self::call_on(&object_id, READ_FIELD_FN, Vec::new(), Followup::Field { t, id })],
                    Purpose::Scroll => vec![Self::call_on(&object_id, READ_SCROLL_FN, Vec::new(), Followup::ElementScroll { t, id })],
                    Purpose::Focus => {
                        self.focus = Some(id);
                        let (x, y) = self.last_ptr;
                        let epoch = self.epoch;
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
                                focus: Some(id),
                                tx: None,
                                ty: None,
                            }),
                        );
                        Vec::new()
                    }
                    Purpose::SelAnchor { ao, fo, focus_handle } => {
                        self.take(focus_handle, t, Purpose::SelFocus { anchor: id, ao, fo })
                    }
                    Purpose::SelFocus { anchor, ao, fo } => {
                        let epoch = self.epoch;
                        self.push(
                            t,
                            EventPayload::Sel(SelEvent { epoch, a_id: anchor, a_off: ao, f_id: id, f_off: fo }),
                        );
                        Vec::new()
                    }
                }
            }
            Followup::Field { t, id } => {
                let Some(v) = result.ok().and_then(|r| r.pointer("/result/value")).cloned() else {
                    return Vec::new();
                };
                let tag = v.get("tag").and_then(|s| s.as_str()).unwrap_or("");
                let ty = v.get("type").and_then(|s| s.as_str()).unwrap_or("");
                let mut state = InputState { id, val: None, chk: None, sel: None };
                match (tag, ty) {
                    ("select", _) => state.sel = v.get("s").and_then(|s| s.as_i64()).filter(|s| *s >= 0).map(|s| s as usize),
                    ("input", "checkbox" | "radio") => state.chk = v.get("c").and_then(|c| c.as_bool()),
                    ("input", "password") => state.val = Some("••••".into()),
                    _ => state.val = v.get("v").and_then(|s| s.as_str()).map(|s| s.to_string()),
                }
                self.inputs.insert(id, state.clone());
                let epoch = self.epoch;
                self.push(t, EventPayload::Inp(InpEvent { epoch, id, val: state.val, chk: state.chk, sel: state.sel }));
                Vec::new()
            }
            Followup::ElementScroll { t, id } => {
                if let Some(arr) = result.ok().and_then(|r| r.pointer("/result/value")).and_then(|v| v.as_array()) {
                    let x = arr.first().and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let y = arr.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0);
                    self.el_scroll.insert(id, (x, y));
                    let epoch = self.epoch;
                    self.push(t, EventPayload::Scr(ScrEvent { epoch, id, x, y }));
                }
                Vec::new()
            }
            Followup::WindowScroll { t } => {
                if let Ok(r) = result {
                    self.apply_metrics(r);
                    let (x, y) = self.win_scroll;
                    let epoch = self.epoch;
                    self.push(t, EventPayload::Scr(ScrEvent { epoch, id: 0, x, y }));
                }
                Vec::new()
            }
            Followup::ViewportSize { t } => {
                if let Ok(r) = result {
                    self.apply_metrics(r);
                    if let Some(vp) = self.measured_vp {
                        self.push(t, EventPayload::Vp(VpEvent { w: vp.w, h: vp.h, dpr: vp.dpr }));
                    }
                }
                Vec::new()
            }
            Followup::MarkTarget { t, name, label, sel, data } => {
                let id = result
                    .ok()
                    .and_then(|r| r.get("nodeId"))
                    .and_then(|n| n.as_u64())
                    .map(|n| n as u32)
                    .filter(|id| *id != 0 && self.mirror.nodes.contains_key(id));
                self.record_mark(t, name, label, sel, id, data);
                Vec::new()
            }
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
                let t = self.stamp(now_ms);
                let epoch = self.epoch;
                self.push(t, EventPayload::Can(domcast_format::CanEvent { epoch, id, asset: key, w, h }));
                Vec::new()
            }
        }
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
            self.measured_vp = Some(Viewport { w: w.round() as u32, h: h.round() as u32, dpr });
        }
    }

    /// Applies `DOMSnapshot.captureSnapshot`: live form values and `currentSrc`.
    fn apply_snapshot(&mut self, r: &Value) {
        let strings: Vec<&str> = r
            .get("strings")
            .and_then(|s| s.as_array())
            .map(|a| a.iter().map(|s| s.as_str().unwrap_or("")).collect())
            .unwrap_or_default();
        let s = |i: &Value| i.as_u64().and_then(|i| strings.get(i as usize)).copied().unwrap_or("");
        for doc in r.get("documents").and_then(|d| d.as_array()).into_iter().flatten() {
            let nodes = &doc["nodes"];
            let backends: Vec<u32> = nodes
                .get("backendNodeId")
                .and_then(|b| b.as_array())
                .map(|a| a.iter().map(|b| b.as_u64().unwrap_or(0) as u32).collect())
                .unwrap_or_default();
            let id_of = |idx: &Value| {
                idx.as_u64()
                    .and_then(|i| backends.get(i as usize))
                    .and_then(|b| self.mirror.by_backend.get(b))
                    .copied()
            };
            let rare_strings = |key: &str| -> Vec<(u32, String)> {
                let idx = nodes.pointer(&format!("/{key}/index")).and_then(|i| i.as_array());
                let val = nodes.pointer(&format!("/{key}/value")).and_then(|v| v.as_array());
                match (idx, val) {
                    (Some(idx), Some(val)) => idx
                        .iter()
                        .zip(val)
                        .filter_map(|(i, v)| Some((id_of(i)?, s(v).to_string())))
                        .collect(),
                    _ => Vec::new(),
                }
            };
            let rare_bool = |key: &str| -> HashSet<u32> {
                nodes
                    .pointer(&format!("/{key}/index"))
                    .and_then(|i| i.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(id_of)
                    .collect()
            };
            let values: Vec<(u32, String)> = rare_strings("inputValue").into_iter().chain(rare_strings("textValue")).collect();
            let checked = rare_bool("inputChecked");
            let selected = rare_bool("optionSelected");
            let srcs = rare_strings("currentSourceURL");

            for (id, val) in values {
                let ty = self.mirror.attr(id, "type").unwrap_or("").to_ascii_lowercase();
                if matches!(ty.as_str(), "checkbox" | "radio") {
                    continue;
                }
                let val = if ty == "password" { "••••".to_string() } else { val };
                self.inputs.insert(id, InputState { id, val: Some(val), chk: None, sel: None });
            }
            for id in self.mirror.elements_by_tag("input") {
                let ty = self.mirror.attr(id, "type").unwrap_or("").to_ascii_lowercase();
                if matches!(ty.as_str(), "checkbox" | "radio") {
                    self.inputs.insert(id, InputState { id, val: None, chk: Some(checked.contains(&id)), sel: None });
                }
            }
            for select in self.mirror.elements_by_tag("select") {
                let options = self.options_of(select);
                if let Some(i) = options.iter().position(|o| selected.contains(o)) {
                    self.inputs.insert(select, InputState { id: select, val: None, chk: None, sel: Some(i) });
                }
            }
            for (id, url) in srcs {
                if self.mirror.tag(id).is_some_and(|t| t.eq_ignore_ascii_case("img"))
                    && let Some(b) = self.mirror.nodes.get(&id).map(|n| n.backend)
                    && is_http(&url)
                {
                    self.current_src.insert(b, url);
                }
            }
        }
    }

    fn options_of(&self, select: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut stack: Vec<u32> = self.mirror.nodes.get(&select).map(|n| n.children.iter().rev().copied().collect()).unwrap_or_default();
        while let Some(id) = stack.pop() {
            match self.mirror.tag(id).map(|t| t.to_ascii_lowercase()) {
                Some(t) if t == "option" => out.push(id),
                Some(t) if t == "optgroup" => {
                    if let Some(n) = self.mirror.nodes.get(&id) {
                        stack.extend(n.children.iter().rev().copied());
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn store_body(&mut self, res: &Value, key: &str, url: String, mime: Option<&str>, res_type: &str) {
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
        if bytes.is_empty() {
            return;
        }
        let _ = res_type;
        let mime = infer_mime(&url, mime, &bytes);
        self.emit_asset(url, &mime, bytes);
    }

    /// Ends the recording: flushes everything to the sink and calls `on_end` with the final
    /// metadata. Call once, after the last event.
    pub fn end(&mut self, now_ms: u64) {
        if self.kf_waiting.take().is_some() || (!self.has_keyframe() && self.mirror.root.is_some()) {
            self.emit_kf(KfReason::NewDocument, now_ms);
        }
        self.flush_mut();
        let now = self.stamp(now_ms);
        let url = Some(self.mirror.document_url())
            .filter(|u| !u.is_empty() && u != "about:blank")
            .or_else(|| (!self.nav_url.is_empty()).then(|| self.nav_url.clone()))
            .unwrap_or_else(|| self.opts.url.clone().unwrap_or_default());
        let title = self.mirror.title();
        let viewport = self.vp();
        if self.origin_t.is_none() {
            // Nothing was ever rendered (e.g. the page never committed): an empty document.
            let el = |id, tag: &str, children| DomNode::Element {
                id,
                tag: tag.into(),
                attrs: BTreeMap::new(),
                children,
                ns: None,
            };
            let frame = FrameSnapshot {
                url: url.clone(),
                title: title.clone(),
                vp: viewport,
                color_scheme: Some(self.opts.color_scheme),
                scroll: [0.0, 0.0],
                sheets: Vec::new(),
                adopted_sheets: Vec::new(),
                tree: el(0, "#doc", vec![el(1, "html", vec![el(2, "body", Vec::new())])]),
                inputs: Vec::new(),
                top_layer: Vec::new(),
            };
            self.emit(DcastEvent::new(now, EventPayload::Kf(KfEvent { epoch: 0, frame })));
        }
        let origin = self.origin_t.unwrap_or(now);
        let mut pages = std::mem::take(&mut self.pages);
        for p in &mut pages {
            p.t = p.t.saturating_sub(origin);
        }
        if pages.is_empty() {
            pages.push(PageEntry { t: 0, url: url.clone(), title: title.clone(), epoch: 0 });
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
            duration_ms: now.saturating_sub(origin).max(self.last_emit_t),
            pages,
            markers,
        };
        self.sink.on_end(meta);
    }
}

fn collect_adopted(node: &Value, out: &mut Vec<(u32, Vec<String>)>) {
    if let (Some(id), Some(ids)) = (
        node.get("nodeId").and_then(|n| n.as_u64()),
        node.get("adoptedStyleSheets").and_then(|a| a.as_array()),
    ) && !ids.is_empty()
    {
        out.push((id as u32, ids.iter().filter_map(|s| s.as_str().map(|s| s.to_string())).collect()));
    }
    for key in ["children", "shadowRoots"] {
        for c in node.get(key).and_then(|c| c.as_array()).into_iter().flatten() {
            collect_adopted(c, out);
        }
    }
    if let Some(d) = node.get("contentDocument") {
        collect_adopted(d, out);
    }
}

/// Fractional (0..1) position of viewport point `x,y` inside a `DOM.getBoxModel` border box.
fn box_fraction(r: &Value, x: f64, y: f64) -> Option<(f64, f64)> {
    let quad: Vec<f64> = r
        .pointer("/model/border")?
        .as_array()?
        .iter()
        .filter_map(|v| v.as_f64())
        .collect();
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

fn str_at(v: &Value, ptr: &str) -> String {
    v.pointer(ptr).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

fn u32_at(v: &Value, ptr: &str) -> u32 {
    v.pointer(ptr).and_then(|v| v.as_u64()).unwrap_or(0) as u32
}

fn is_http(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

fn is_non_asset_type(res_type: &str) -> bool {
    matches!(res_type, "Document" | "Script" | "XHR" | "Fetch" | "WebSocket" | "EventSource")
}

fn collect_frame_resources(frame_tree: &Value, out: &mut Vec<(String, String, String, String)>) {
    let frame_id = str_at(frame_tree, "/frame/id");
    for r in frame_tree.get("resources").and_then(|v| v.as_array()).into_iter().flatten() {
        let url = str_at(r, "/url");
        if !url.is_empty() {
            out.push((frame_id.clone(), url, str_at(r, "/type"), str_at(r, "/mimeType")));
        }
    }
    for c in frame_tree.get("childFrames").and_then(|v| v.as_array()).into_iter().flatten() {
        collect_frame_resources(c, out);
    }
}
