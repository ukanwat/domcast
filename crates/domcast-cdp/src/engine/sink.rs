//! Where the engine's output goes. The engine streams finished `.dcast` events and captured
//! asset bytes into an [`EventSink`] as they happen; [`ArchiveSink`] (the `.dcast` file writer)
//! collects them and packs the archive at the end. A live sink (e.g. a WebSocket for
//! `rec --live`) implements the same trait.
//!
//! Invariant: a sink's on-disk bytes are always post-redaction. Events and assets reach a sink
//! unredacted (redaction rules need the whole recording), so [`ArchiveSink`] holds them in memory
//! only and writes nothing; the host redacts the finished archive before it writes the file.
//! What persists a recording while it runs (the journal against a killed recorder,
//! `domcast_stream::journal`) writes events already redacted, as a stream sends them. A launched browser's own profile is
//! kept off disk too (`--incognito`, see `chrome.rs`).

use super::transport::MaybeSend;
use crate::assets::{collect_external_subresource_urls, infer_mime, rewrite_archive_assets};
use domcast_format::{
    DcastArchive, DcastDocument, DcastEvent, DcastMeta, DomNode, EventPayload, FLAG_HAS_TRACE,
    FLAG_SANITIZED, FrameSnapshot, KfEvent, reconstruct_at,
};
use std::hash::{Hash, Hasher};
use std::collections::{BTreeMap, HashMap};

/// Receives a recording incrementally.
///
/// Contract:
/// - `on_event`: timeline order, `t` in ms since the first keyframe and non-decreasing. The
///   first event is a `kf` at `t = 0`. URLs are the page's original URLs (packing them into
///   `dcast://a/<hash>` is the sink's job, using the bytes from `on_asset`).
/// - `on_asset`: exact bytes for a URL the page loaded (or a `canvas:<hash>` key referenced by a
///   `can` event). The same key may arrive again with newer bytes; last wins.
/// - `on_end`: called once with the final metadata (pages, markers, duration) and the page's
///   final state `(epoch, frame)` read at stop. Replaying the stream must reproduce that
///   frame; sinks can verify it (see [`ArchiveSink`]). Nothing follows.
pub trait EventSink: MaybeSend {
    fn on_event(&mut self, event: DcastEvent);
    fn on_asset(&mut self, key: &str, mime: &str, bytes: Vec<u8>);
    fn on_end(&mut self, meta: DcastMeta, final_state: Option<(u32, FrameSnapshot)>);
    /// Brackets the events that are the result of state read `index` (`done = false` before
    /// them, `true` after; there may be none). Lets a consumer handle one read's changes as a
    /// unit and know which inputs a state reflects (`ReadStats::started` names the reads).
    fn on_read_result(&mut self, _index: u64, _done: bool) {}
    /// The page's JS dialog opened (`{type, message, default}`) or closed (`None`). Browser UI
    /// shown now, not a timeline event (the `dialog` marks record it in order, and a read in
    /// flight holds them while the dialog blocks the page): live consumers show it at once.
    fn on_dialog(&mut self, _dialog: Option<&serde_json::Value>) {}
}

/// A live consumer beside [`ArchiveSink`] (e.g. a WebSocket stream, `rec --stream`). It sees
/// every event and asset the archive gets, as they come, and changes none of them: what is
/// recorded never depends on who watches, so `rec --stream -o f` and `rec -o f` write the same
/// file from the same events.
pub trait Tap: MaybeSend {
    fn on_event(&mut self, event: &DcastEvent);
    fn on_asset(&mut self, key: &str, mime: &str, bytes: &[u8]);
    /// Recording ended (see [`EventSink::on_end`]).
    fn on_end(&mut self, meta: &DcastMeta, final_state: Option<&(u32, FrameSnapshot)>);
    /// See [`EventSink::on_read_result`].
    fn on_read_result(&mut self, _index: u64, _done: bool) {}
    /// See [`EventSink::on_dialog`].
    fn on_dialog(&mut self, _dialog: Option<&serde_json::Value>) {}
}

/// Several consumers, each seeing everything, in order (e.g. the journal and a stream).
impl Tap for Vec<Box<dyn Tap>> {
    fn on_event(&mut self, event: &DcastEvent) {
        self.iter_mut().for_each(|t| t.on_event(event));
    }
    fn on_asset(&mut self, key: &str, mime: &str, bytes: &[u8]) {
        self.iter_mut().for_each(|t| t.on_asset(key, mime, bytes));
    }
    fn on_end(&mut self, meta: &DcastMeta, final_state: Option<&(u32, FrameSnapshot)>) {
        self.iter_mut().for_each(|t| t.on_end(meta, final_state));
    }
    fn on_read_result(&mut self, index: u64, done: bool) {
        self.iter_mut().for_each(|t| t.on_read_result(index, done));
    }
    fn on_dialog(&mut self, dialog: Option<&serde_json::Value>) {
        self.iter_mut().for_each(|t| t.on_dialog(dialog));
    }
}

/// Result of replaying a recording against the page's final state.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SelfCheck {
    /// Replay matched the final state (before any correction).
    pub ok: bool,
    pub expected_nodes: usize,
    pub replayed_nodes: usize,
    pub structure_match: bool,
    pub text_match: bool,
    /// A corrective keyframe was appended so the file ends in the true state.
    pub corrected: bool,
}

/// (node count, order-sensitive structure hash, text hash) of a tree.
fn fingerprint(tree: &DomNode) -> (usize, u64, u64) {
    fn walk(n: &DomNode, count: &mut usize, s: &mut impl Hasher, t: &mut impl Hasher) {
        *count += 1;
        n.id().hash(s);
        match n {
            DomNode::Element { tag, attrs, children, .. } => {
                tag.hash(s);
                attrs.hash(s);
                children.len().hash(s);
                for c in children {
                    walk(c, count, s, t);
                }
            }
            DomNode::ShadowRoot { children, sheets, .. } => {
                "#s".hash(s);
                sheets.hash(s);
                for c in children {
                    walk(c, count, s, t);
                }
            }
            DomNode::Text { id, text } | DomNode::Comment { id, text } => {
                (id, text).hash(t);
            }
            DomNode::Doctype { name, .. } => name.hash(s),
            DomNode::Frame { frame, .. } => walk(&frame.tree, count, s, t),
        }
    }
    let (mut count, mut s, mut t) = (
        0,
        std::collections::hash_map::DefaultHasher::new(),
        std::collections::hash_map::DefaultHasher::new(),
    );
    walk(tree, &mut count, &mut s, &mut t);
    (count, s.finish(), t.finish())
}

/// Replays `doc` to its end with domcast-format's reconstructor and compares with the final
/// state. On mismatch, appends a corrective keyframe.
fn self_check(doc: &mut DcastDocument, epoch: u32, frame: FrameSnapshot) -> SelfCheck {
    domcast_format::sort_events(&mut doc.events);
    let end = doc.events.last().map(|e| e.t).unwrap_or(0).max(doc.meta.duration_ms);
    let expected = fingerprint(&frame.tree);
    let replayed = reconstruct_at(doc, end)
        .ok()
        .filter(|vd| vd.epoch == epoch)
        .map(|vd| fingerprint(&vd.to_frame_snapshot().tree));
    let mut check = SelfCheck {
        expected_nodes: expected.0,
        replayed_nodes: replayed.map(|r| r.0).unwrap_or(0),
        structure_match: replayed.is_some_and(|r| r.0 == expected.0 && r.1 == expected.1),
        text_match: replayed.is_some_and(|r| r.2 == expected.2),
        ..Default::default()
    };
    check.ok = check.structure_match && check.text_match;
    if !check.ok {
        doc.events.push(DcastEvent::new(end, EventPayload::Kf(KfEvent { epoch, frame, extra: Default::default() })));
        check.corrected = true;
    }
    check
}

#[derive(Debug, Clone)]
struct Asset {
    mime: String,
    bytes: Vec<u8>,
}

/// The `.dcast` file writer: buffers the stream, then [`take`](Self::take) yields a
/// [`PendingArchive`] to pack, sanitize and encode.
#[derive(Default)]
pub struct ArchiveSink {
    events: Vec<DcastEvent>,
    assets: HashMap<String, Asset>,
    meta: Option<DcastMeta>,
    final_state: Option<(u32, FrameSnapshot)>,
    tap: Option<Box<dyn Tap>>,
}

impl ArchiveSink {
    pub fn new() -> Self {
        Self::default()
    }

    /// Also hands everything to `tap` (see [`Tap`]).
    pub fn with_tap(tap: Box<dyn Tap>) -> Self {
        Self {
            tap: Some(tap),
            ..Self::default()
        }
    }

    pub fn has_asset(&self, key: &str) -> bool {
        self.assets.contains_key(key)
    }

    /// The finished recording (empty if `on_end` has not been called), self-checked against
    /// the final page state.
    pub fn take(&mut self) -> Option<PendingArchive> {
        let meta = self.meta.take()?;
        let mut doc = DcastDocument {
            v: 1,
            meta,
            assets: BTreeMap::new(),
            audio: Vec::new(),
            events: std::mem::take(&mut self.events),
            annotations: Vec::new(),
            extra: Default::default(),
        };
        let final_frame = self.final_state.as_ref().map(|(_, f)| f.clone());
        let self_check = self.final_state.take().map(|(epoch, frame)| self_check(&mut doc, epoch, frame));
        Some(PendingArchive {
            archive: DcastArchive::new(doc),
            assets: std::mem::take(&mut self.assets),
            lost: BTreeMap::new(),
            self_check,
            final_frame,
        })
    }
}

impl EventSink for ArchiveSink {
    fn on_read_result(&mut self, index: u64, done: bool) {
        if let Some(tap) = &mut self.tap {
            tap.on_read_result(index, done);
        }
    }

    fn on_dialog(&mut self, dialog: Option<&serde_json::Value>) {
        if let Some(tap) = &mut self.tap {
            tap.on_dialog(dialog);
        }
    }

    fn on_event(&mut self, event: DcastEvent) {
        if let Some(tap) = &mut self.tap {
            tap.on_event(&event);
        }
        self.events.push(event);
    }

    fn on_asset(&mut self, key: &str, mime: &str, bytes: Vec<u8>) {
        if let Some(tap) = &mut self.tap {
            tap.on_asset(key, mime, &bytes);
        }
        if !bytes.is_empty() {
            self.assets.insert(
                key.to_string(),
                Asset {
                    mime: mime.to_string(),
                    bytes,
                },
            );
        }
    }

    fn on_end(&mut self, meta: DcastMeta, final_state: Option<(u32, FrameSnapshot)>) {
        if let Some(tap) = &mut self.tap {
            tap.on_end(&meta, final_state.as_ref());
        }
        self.meta = Some(meta);
        self.final_state = final_state;
    }
}

/// A resource the page loaded and shows whose bytes could not be recorded.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LostAsset {
    pub url: String,
    pub reason: String,
}

/// A recorded document whose external URLs are not yet packed. Bytes come only from what the
/// browser loaded; [`missing_urls`](Self::missing_urls) lists references it never loaded, which
/// [`finalize`](Self::finalize) strips (they were not rendered).
pub struct PendingArchive {
    archive: DcastArchive,
    assets: HashMap<String, Asset>,
    /// See [`super::RecorderEngine::lost`].
    pub(super) lost: BTreeMap<String, String>,
    /// Replay of the stream vs. the page's final state (`None` if no final state was read).
    pub self_check: Option<SelfCheck>,
    /// The page's final state read at stop (before packing/sanitizing).
    pub final_frame: Option<FrameSnapshot>,
}

impl PendingArchive {
    pub fn document(&self) -> &DcastDocument {
        &self.archive.doc
    }

    /// External `http(s)` subresources referenced by the document but never captured.
    pub fn missing_urls(&self) -> Vec<String> {
        let mut urls: Vec<String> = collect_external_subresource_urls(&self.archive)
            .into_iter()
            .filter(|u| !self.assets.contains_key(u))
            .collect();
        urls.sort();
        urls
    }

    /// The [`missing_urls`](Self::missing_urls) the page did show and whose bytes the browser
    /// could not give: the recording lacks something that was on screen.
    pub fn lost_assets(&self) -> Vec<LostAsset> {
        self.missing_urls()
            .into_iter()
            .filter_map(|url| {
                let reason = self.lost.get(url.split('#').next().unwrap_or(&url))?.clone();
                Some(LostAsset { url, reason })
            })
            .collect()
    }

    pub fn add_asset(&mut self, url: String, mime: Option<&str>, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        let mime = infer_mime(&url, mime, &bytes);
        self.assets.insert(url, Asset { mime, bytes });
    }

    /// Packs assets, rewrites every external URL to `dcast://a/<hash>` (inlining `@import`ed
    /// stylesheets), sanitizes and sets the header flags.
    pub fn finalize(self) -> Result<DcastArchive, domcast_format::DcastError> {
        let mut archive = self.archive;
        domcast_format::sort_events(&mut archive.doc.events);
        let css_by_url: HashMap<String, String> = self
            .assets
            .iter()
            .filter(|(_, a)| a.mime.starts_with("text/css"))
            .filter_map(|(u, a)| Some((u.clone(), String::from_utf8(a.bytes.clone()).ok()?)))
            .collect();
        let mut assets: Vec<(String, Asset)> = self.assets.into_iter().collect();
        assets.sort_by(|a, b| a.0.cmp(&b.0));
        let mut url_to_hash = HashMap::new();
        for (url, asset) in assets {
            let orig = (url.starts_with("http://") || url.starts_with("https://")).then(|| url.clone());
            let hash = archive.add_asset(asset.bytes, asset.mime, orig);
            url_to_hash.insert(url, hash);
        }
        rewrite_archive_assets(&mut archive, &url_to_hash, &css_by_url);
        archive.sanitize();
        if archive.doc.has_trace() {
            archive.flags |= FLAG_HAS_TRACE;
        }
        archive.flags |= FLAG_SANITIZED;
        archive.rebuild_asset_offsets()?;
        Ok(archive)
    }
}
