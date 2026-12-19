//! Turns the engine's events into the events a stream carries: redacted with `patch` rules
//! ([`LivePatch`], text assets included), asset URLs packed as `dcast://a/<hash>`, and
//! sanitized. Sensitive inputs (passwords, card numbers, one-time codes) are already masked by
//! the engine, for files and streams alike. Sans-IO and deterministic.
//!
//! Asset bytes usually arrive after the event that references them (an `<img>` is inserted,
//! then loads). Such references are kept as pending "slots" (an attribute, a `<style>` text, a
//! stylesheet) holding the raw value; when the bytes arrive, the slot is re-rewritten and a
//! fix-up event (`mut` attr/txt or `css` replace) is published, so the viewer and the file
//! both end up pointing at the packed asset.

use domcast_cdp::assets::{
    collect_style_text_ids, rewrite_css, rewrite_frame, rewrite_node, rewrite_url_attr,
};
use domcast_cdp::{infer_mime, resolve_url};
use domcast_format::{
    ColorScheme, CssEvent, CssOp, DcastArchive, DcastDocument, DcastEvent, DcastMeta, DomNode, EventPayload,
    FrameSnapshot, MarkEvent, MutEvent, UrlAttr, Viewport, sanitize_document, subresource_attr,
};
use domcast_opt::{LivePatch, PatchSpec};
use regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

#[derive(Debug, Clone, Default)]
pub struct PublishOpts {
    /// `patch` rules applied before anything leaves the machine.
    pub redact: Option<PatchSpec>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Css,
    Srcset,
    Url,
    LinkHref,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Slot {
    Attr(u32, String),
    Text(u32),
    Sheet(u32),
}

#[derive(Debug, Clone)]
struct SlotVal {
    kind: Kind,
    raw: String,
    base: String,
    /// The value last published for this slot.
    published: String,
}

/// A packed asset: content hash, MIME type, bytes.
#[derive(Debug, Clone)]
pub struct PackedAsset {
    pub hash: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

pub struct Publisher {
    patch: Option<LivePatch>,
    epoch: u32,
    base: String,
    last_t: u64,
    url_to_hash: HashMap<String, String>,
    /// Full SHA-256 (hex) of the bytes behind each asset key handed out (see `asset_key`).
    keys: HashMap<String, String>,
    css_by_url: HashMap<String, String>,
    style_text_ids: HashSet<u32>,
    slots: HashMap<Slot, SlotVal>,
    scratch: DcastDocument,
}

impl Publisher {
    pub fn new(opts: PublishOpts) -> Result<Self, domcast_format::DcastError> {
        let patch = opts.redact.as_ref().map(LivePatch::new).transpose()?;
        Ok(Self {
            patch,
            epoch: 0,
            base: String::new(),
            last_t: 0,
            url_to_hash: HashMap::new(),
            keys: HashMap::new(),
            css_by_url: HashMap::new(),
            style_text_ids: HashSet::new(),
            slots: HashMap::new(),
            scratch: DcastDocument {
                v: 1,
                meta: DcastMeta {
                    created_at: String::new(),
                    generator: String::new(),
                    title: String::new(),
                    url: String::new(),
                    viewport: Viewport { w: 0, h: 0, dpr: 1.0, extra: Default::default() },
                    color_scheme: ColorScheme::default(),
                    duration_ms: 0,
                    pages: Vec::new(),
                    markers: Vec::new(),
                    extra: Default::default(),
                },
                assets: Default::default(),
                audio: Vec::new(),
                annotations: Vec::new(),
                events: Vec::new(),
                extra: Default::default(),
            },
        })
    }

    /// The asset key of `bytes` (`DcastArchive::asset_key`): different bytes never share one.
    pub fn asset_key(&mut self, bytes: &[u8]) -> String {
        use sha2::Digest;
        let full = hex::encode(sha2::Sha256::digest(bytes));
        let key = DcastArchive::asset_key(bytes, |k| self.keys.get(k).is_some_and(|f| *f != full));
        self.keys.entry(key.clone()).or_insert(full);
        key
    }

    /// Hash of the bytes captured for `url`, if any.
    pub fn hash_of(&self, url: &str) -> Option<&str> {
        self.url_to_hash.get(url).map(|s| s.as_str())
    }

    /// Publishes one engine event (empty if a `remove` rule dropped it).
    pub fn event(&mut self, mut ev: DcastEvent) -> Vec<DcastEvent> {
        // Redaction is `patch`'s own code, one event at a time (selectors are judged on the
        // whole state after the event, never on the event's own subtrees alone).
        if let Some(p) = &mut self.patch
            && !p.apply(&mut ev)
        {
            return Vec::new();
        }
        self.last_t = self.last_t.max(ev.t);
        self.track(&ev);
        self.record_slots(&ev);
        self.rewrite(&mut ev);
        self.sanitize(ev)
    }

    /// A JS dialog as viewers are shown it (`{type, message, default}`), redacted with the same
    /// rules as its `dialog` mark in the stream and the file. Dropped by a rule: its type only.
    pub fn dialog(&mut self, d: &serde_json::Value) -> serde_json::Value {
        let label = d["message"].as_str().map(String::from);
        let mut ev = DcastEvent::new(self.last_t, EventPayload::Mark(MarkEvent { name: "dialog".into(), label, id: None, sel: None, data: Some(d.clone()), extra: Default::default() }));
        if let Some(p) = &mut self.patch
            && !p.apply(&mut ev)
        {
            return serde_json::json!({ "type": d["type"] });
        }
        match ev.payload {
            EventPayload::Mark(m) => m.data.unwrap_or_default(),
            _ => serde_json::json!({ "type": d["type"] }),
        }
    }

    /// Registers captured bytes (redacted first if they are text). Returns the packed asset and
    /// fix-up events for references published before the bytes arrived.
    pub fn asset(&mut self, key: &str, mime: &str, bytes: &[u8]) -> (Option<PackedAsset>, Vec<DcastEvent>) {
        if bytes.is_empty() {
            return (None, Vec::new());
        }
        let mime = infer_mime(key, Some(mime), bytes);
        let redacted;
        let bytes = match &mut self.patch {
            Some(p) => {
                redacted = p.apply_asset(&mime, bytes);
                &redacted[..]
            }
            None => bytes,
        };
        let hash = self.asset_key(bytes);
        if mime.starts_with("text/css")
            && let Ok(text) = std::str::from_utf8(bytes)
        {
            self.css_by_url.insert(key.to_string(), text.to_string());
        }
        let known = self.url_to_hash.insert(key.to_string(), hash.clone()).as_deref() == Some(hash.as_str());
        let fixups = if known { Vec::new() } else { self.fixups() };
        (
            Some(PackedAsset {
                hash,
                mime,
                bytes: bytes.to_vec(),
            }),
            fixups,
        )
    }

    fn track(&mut self, ev: &DcastEvent) {
        match &ev.payload {
            EventPayload::Kf(kf) => {
                self.epoch = kf.epoch;
                self.base = kf.frame.url.clone();
                self.slots.clear();
                self.style_text_ids.clear();
                collect_style_text_ids(&kf.frame.tree, false, &mut self.style_text_ids);
            }
            EventPayload::Mut(m) => {
                for id in &m.rem {
                    self.slots.retain(|k, _| !matches!(k, Slot::Attr(i, _) | Slot::Text(i) if i == id));
                }
                for add in &m.add {
                    collect_style_text_ids(&add.n, false, &mut self.style_text_ids);
                }
            }
            EventPayload::Nav(n) => self.base = n.url.clone(),
            _ => {}
        }
    }

    fn record_slots(&mut self, ev: &DcastEvent) {
        let base = self.base.clone();
        match &ev.payload {
            EventPayload::Kf(kf) => self.record_frame(&kf.frame),
            EventPayload::Mut(m) => {
                for add in &m.add {
                    self.record_node(&add.n, &base, false);
                }
                for (id, text) in &m.txt {
                    if self.style_text_ids.contains(id) {
                        self.set_slot(Slot::Text(*id), Kind::Css, text, &base);
                    }
                }
                for (id, name, val) in &m.attr {
                    let slot = Slot::Attr(*id, name.clone());
                    match (attr_kind_by_name(name), val) {
                        (Some(kind), Some(v)) => self.set_slot(slot, kind, v, &base),
                        _ => {
                            self.slots.remove(&slot);
                        }
                    }
                }
            }
            EventPayload::Css(c) => {
                if let (Some(id), Some(css), CssOp::Add | CssOp::Replace) = (c.sheet_id, &c.css, c.op) {
                    self.set_slot(Slot::Sheet(id), Kind::Css, css, &base);
                }
            }
            _ => {}
        }
    }

    fn record_frame(&mut self, frame: &FrameSnapshot) {
        for s in &frame.sheets {
            self.set_slot(Slot::Sheet(s.id), Kind::Css, &s.css, &frame.url);
        }
        self.record_node(&frame.tree, &frame.url, false);
    }

    fn record_node(&mut self, node: &DomNode, base: &str, in_style: bool) {
        match node {
            DomNode::Element {
                id,
                tag,
                attrs,
                children,
                ns,
            } => {
                let lower_tag = tag.to_ascii_lowercase();
                for (k, v) in attrs {
                    let lk = k.to_ascii_lowercase();
                    let kind = if lk == "style" {
                        Some(Kind::Css)
                    } else if subresource_attr(&lower_tag, &lk, *ns) != UrlAttr::None {
                        Some(match (subresource_attr(&lower_tag, &lk, *ns), lower_tag.as_str()) {
                            (UrlAttr::Srcset, _) => Kind::Srcset,
                            (_, "link") => Kind::LinkHref,
                            _ => Kind::Url,
                        })
                    } else {
                        None
                    };
                    if let Some(kind) = kind {
                        self.set_slot(Slot::Attr(*id, k.clone()), kind, v, base);
                    }
                }
                let is_style = lower_tag == "style";
                for c in children {
                    self.record_node(c, base, is_style);
                }
            }
            DomNode::Text { id, text } if in_style => self.set_slot(Slot::Text(*id), Kind::Css, text, base),
            DomNode::ShadowRoot { children, .. } => {
                for c in children {
                    self.record_node(c, base, false);
                }
            }
            DomNode::Frame { frame, .. } => {
                let frame = frame.as_ref().clone();
                self.record_frame(&frame);
            }
            _ => {}
        }
    }

    /// Keeps `slot` only while its raw value references a URL whose bytes are not known yet.
    fn set_slot(&mut self, slot: Slot, kind: Kind, raw: &str, base: &str) {
        if !self.unresolved(kind, raw, base) {
            self.slots.remove(&slot);
            return;
        }
        let published = self.rewrite_value(kind, raw, base);
        self.slots.insert(
            slot,
            SlotVal {
                kind,
                raw: raw.to_string(),
                base: base.to_string(),
                published,
            },
        );
    }

    fn unresolved(&self, kind: Kind, raw: &str, base: &str) -> bool {
        let pending = |u: &str| {
            resolve_url(u, base).is_some_and(|abs| abs.starts_with("http://") || abs.starts_with("https://"))
                && !self.is_known(u, base)
        };
        match kind {
            Kind::Url | Kind::LinkHref => pending(raw),
            Kind::Srcset => raw
                .split(',')
                .filter_map(|p| p.split_whitespace().next())
                .any(pending),
            Kind::Css => CSS_REF.captures_iter(raw).any(|c| {
                let u = c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3)).or_else(|| c.get(4)).or_else(|| c.get(5));
                u.is_some_and(|u| pending(u.as_str().trim()))
            }),
        }
    }

    /// Same lookup as the archive's packer: raw, absolute, then without the fragment.
    fn is_known(&self, raw: &str, base: &str) -> bool {
        let map = &self.url_to_hash;
        let hit = |u: &str| map.contains_key(u) || resolve_url(u, base).is_some_and(|a| map.contains_key(&a));
        hit(raw) || raw.split_once('#').is_some_and(|(no_frag, _)| hit(no_frag))
    }

    fn rewrite_value(&self, kind: Kind, raw: &str, base: &str) -> String {
        let map = &self.url_to_hash;
        match kind {
            Kind::Css => rewrite_css(raw, base, map, &self.css_by_url, &mut HashSet::new()),
            // Every URL a viewer gets is an asset ref or nothing: one whose bytes have not
            // arrived is published empty (and fixed up when they land), never as the page's own
            // URL, which a viewer would resolve against its own origin.
            Kind::Srcset => rewrite_url_attr(UrlAttr::Srcset, raw, base, map).unwrap_or_default(),
            Kind::Url => rewrite_url_attr(UrlAttr::Single, raw, base, map).unwrap_or_default(),
            Kind::LinkHref => {
                let mut attrs = BTreeMap::new();
                attrs.insert("rel".to_string(), "stylesheet".to_string());
                attrs.insert("href".to_string(), raw.to_string());
                let mut n = DomNode::Element {
                    id: 0,
                    tag: "link".into(),
                    attrs,
                    children: Vec::new(),
                    ns: None,
                };
                rewrite_node(&mut n, base, map, &self.css_by_url, &mut HashSet::new());
                match n {
                    DomNode::Element { attrs, .. } => attrs.get("href").cloned().unwrap_or_default(),
                    _ => String::new(),
                }
            }
        }
    }

    /// Same rewrite as `rewrite_archive_assets`, for one event, with the bytes known so far.
    fn rewrite(&self, ev: &mut DcastEvent) {
        let (map, css) = (&self.url_to_hash, &self.css_by_url);
        let base = self.base.as_str();
        let mut visited = HashSet::new();
        match &mut ev.payload {
            EventPayload::Kf(kf) => {
                let base = kf.frame.url.clone();
                rewrite_frame(&mut kf.frame, &base, map, css, &mut visited);
            }
            EventPayload::Mut(m) => {
                for (id, text) in &mut m.txt {
                    if self.style_text_ids.contains(id) {
                        *text = rewrite_css(text, base, map, css, &mut HashSet::new());
                    }
                }
                for add in &mut m.add {
                    rewrite_node(&mut add.n, base, map, css, &mut visited);
                }
                for (_, name, val) in &mut m.attr {
                    if let (Some(kind), Some(v)) = (attr_kind_by_name(name), val.as_mut()) {
                        *v = self.rewrite_value(kind, v, base);
                    }
                }
            }
            EventPayload::Css(c) => {
                if let Some(text) = &mut c.css {
                    *text = rewrite_css(text, base, map, css, &mut HashSet::new());
                }
                if let Some(rule) = &mut c.rule {
                    *rule = rewrite_css(rule, base, map, css, &mut HashSet::new());
                }
            }
            EventPayload::Can(can) => {
                if let Some(hash) = map.get(&can.asset) {
                    can.asset = hash.clone();
                } else if let Some(hash) = can.asset.strip_prefix(domcast_format::ASSET_URL_PREFIX) {
                    can.asset = hash.to_string();
                }
            }
            // A tile frame's bytes arrive (as `tile:<key>`) just before its event.
            EventPayload::Tile(tile) => {
                if let Some(hash) = tile.a.as_ref().and_then(|a| map.get(a)) {
                    tile.a = Some(hash.clone());
                }
            }
            // So do an audio run's (`aud:<key>`).
            EventPayload::Aud(aud) => {
                if let Some(hash) = map.get(&aud.a) {
                    aud.a = hash.clone();
                }
            }
            _ => {}
        }
    }

    fn sanitize(&mut self, ev: DcastEvent) -> Vec<DcastEvent> {
        self.scratch.events.push(ev);
        sanitize_document(&mut self.scratch);
        std::mem::take(&mut self.scratch.events)
    }

    /// Re-rewrites pending slots with the bytes known now; emits the ones that changed.
    fn fixups(&mut self) -> Vec<DcastEvent> {
        let mut changed: Vec<(Slot, String)> = Vec::new();
        let mut done = Vec::new();
        for (slot, v) in &self.slots {
            let now = self.rewrite_value(v.kind, &v.raw, &v.base);
            if now != v.published {
                changed.push((slot.clone(), now));
            }
            if !self.unresolved(v.kind, &v.raw, &v.base) {
                done.push(slot.clone());
            }
        }
        for slot in done {
            self.slots.remove(&slot);
        }
        if changed.is_empty() {
            return Vec::new();
        }
        changed.sort_by_key(|(s, _)| match s {
            Slot::Attr(id, n) => (0, *id, n.clone()),
            Slot::Text(id) => (1, *id, String::new()),
            Slot::Sheet(id) => (2, *id, String::new()),
        });
        let mut m = MutEvent {
            epoch: self.epoch,
            ..Default::default()
        };
        let mut out = Vec::new();
        for (slot, value) in changed {
            if let Some(v) = self.slots.get_mut(&slot) {
                v.published = value.clone();
            }
            match slot {
                Slot::Attr(id, name) => m.attr.push((id, name, Some(value))),
                Slot::Text(id) => m.txt.push((id, value)),
                Slot::Sheet(id) => out.push(DcastEvent::new(
                    self.last_t,
                    EventPayload::Css(CssEvent {
                        epoch: self.epoch,
                        op: CssOp::Replace,
                        sheet_id: Some(id),
                        css: Some(value),
                        idx: None,
                        rule: None,
                        owner_id: None,
                        sheet_ids: None,
                        extra: Default::default(),
                    }),
                )),
            }
        }
        if !m.is_empty() {
            out.insert(0, DcastEvent::new(self.last_t, EventPayload::Mut(m)));
        }
        out.into_iter().flat_map(|ev| self.sanitize(ev)).collect()
    }
}

/// `url(...)` and `@import "..."` references in CSS text.
static CSS_REF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)url\(\s*(?:"([^"]*)"|'([^']*)'|([^)'"]*))\s*\)|@import\s+(?:"([^"]*)"|'([^']*)')"#).unwrap()
});

/// Attribute kinds rewritten on `mut.attr`, as in `rewrite_archive_assets`.
fn attr_kind_by_name(name: &str) -> Option<Kind> {
    match name.to_ascii_lowercase().as_str() {
        "style" => Some(Kind::Css),
        "srcset" => Some(Kind::Srcset),
        "src" | "poster" | "xlink:href" => Some(Kind::Url),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use domcast_format::{InputState, KfEvent, MutAdd, StyleSheetRecord};

    pub fn el(id: u32, tag: &str, attrs: &[(&str, &str)], children: Vec<DomNode>) -> DomNode {
        DomNode::Element {
            id,
            tag: tag.into(),
            attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            children,
            ns: None,
        }
    }

    pub fn frame(tree: DomNode, sheets: Vec<StyleSheetRecord>, inputs: Vec<InputState>) -> FrameSnapshot {
        FrameSnapshot {
            url: "http://site.test/page".into(),
            title: "t".into(),
            vp: Viewport { w: 800, h: 600, dpr: 1.0, extra: Default::default() },
            color_scheme: None,
            scroll: [0.0, 0.0],
            sheets,
            adopted_sheets: Vec::new(),
            tree,
            inputs,
            top_layer: Vec::new(),
            scrollbar: None,
            scrollbars: None,
            opaque: Vec::new(),
            sizes: Vec::new(),
            anims: Vec::new(),
            trans: Vec::new(),
            vstyle: Vec::new(),
            fonts: None,
            webfonts: Vec::new(),
            extra: Default::default(),
        }
    }

    pub fn kf(t: u64, f: FrameSnapshot) -> DcastEvent {
        DcastEvent::new(t, EventPayload::Kf(KfEvent { epoch: 1, frame: f, extra: Default::default() }))
    }

    fn page() -> DomNode {
        el(1, "html", &[], vec![el(2, "body", &[], vec![
            el(3, "input", &[("type", "password"), ("value", "hunter2")], vec![]),
            el(4, "div", &[("class", "secret")], vec![DomNode::text(5, "card 4242")]),
            el(6, "img", &[("src", "/a.png")], vec![]),
            el(7, "input", &[("type", "text")], vec![]),
            el(8, "input", &[("autocomplete", "billing cc-number"), ("value", "4111111111111111")], vec![]),
        ])])
    }

    fn kf_of(evs: &[DcastEvent]) -> &FrameSnapshot {
        match &evs[0].payload {
            EventPayload::Kf(k) => &k.frame,
            _ => panic!("not a kf"),
        }
    }

    fn attr(n: &DomNode, id: u32, name: &str) -> Option<String> {
        match n {
            DomNode::Element { id: i, attrs, children, .. } => {
                if *i == id {
                    return attrs.get(name).cloned();
                }
                children.iter().find_map(|c| attr(c, id, name))
            }
            _ => None,
        }
    }

    /// A tile frame names the packed asset its bytes became (they arrive as `tile:<key>`, just
    /// before the event), as in a file.
    #[test]
    fn tile_frames_name_their_packed_asset() {
        let mut p = Publisher::new(PublishOpts::default()).unwrap();
        p.event(kf(0, frame(page(), vec![], vec![])));
        let (asset, _) = p.asset("tile:0011223344556677", "video/x-dcast-tile", b"frame bytes");
        let hash = asset.unwrap().hash;
        let tile = domcast_format::TileEvent { epoch: 1, id: 6, w: 2, h: 2, css_box: Some([1.0, 1.0]), a: Some("tile:0011223344556677".into()), key: true, codec: Some("vp09.00.10.08.01.06.06.06.00".into()), drm: false, snd: false, extra: Default::default() };
        let out = p.event(DcastEvent::new(10, EventPayload::Tile(tile)));
        let EventPayload::Tile(t) = &out[0].payload else { panic!("{out:?}") };
        assert_eq!(t.a.as_deref(), Some(hash.as_str()));
    }

    /// Sensitive inputs are masked in one place, the engine (M2): the publisher has no second
    /// copy of that rule and no switch for it, so what it is given is what it sends.
    #[test]
    fn masking_is_the_engines_alone() {
        let mut p = Publisher::new(PublishOpts::default()).unwrap();
        let inputs = vec![InputState { id: 3, val: Some("as-given".into()), chk: None, sel: None, extra: Default::default() }];
        let out = p.event(kf(0, frame(page(), vec![], inputs)));
        let f = kf_of(&out);
        assert_eq!(f.inputs[0].val.as_deref(), Some("as-given"));
        assert_eq!(attr(&f.tree, 3, "value").as_deref(), Some("hunter2"), "the page() fixture's attribute, untouched");
    }

    #[test]
    fn a_dialog_is_shown_as_redacted_as_its_mark() {
        let spec = serde_json::from_value(serde_json::json!({ "ops": [{ "op": "redact", "match": "TOPSECRET" }] })).unwrap();
        let mut p = Publisher::new(PublishOpts { redact: Some(spec) }).unwrap();
        let d = p.dialog(&serde_json::json!({ "type": "prompt", "message": "Key TOPSECRET?", "default": "TOPSECRET" }));
        assert_eq!(d["type"], "prompt");
        assert!(!d.to_string().contains("TOPSECRET") && d["message"].as_str().unwrap().contains("[REDACTED]"), "{d}");
        let mut plain = Publisher::new(PublishOpts::default()).unwrap();
        assert_eq!(plain.dialog(&serde_json::json!({ "type": "alert", "message": "hi" }))["message"], "hi");
    }

    #[test]
    fn redacts_with_patch_rules_across_events() {
        let spec: PatchSpec = serde_json::from_str(
            r##"{"ops":[{"op":"redact","selector":".secret"},{"op":"redact","match":"re:/\\d{4}-\\d{4}/"},{"op":"remove","selector":"#gone"}]}"##,
        )
        .unwrap();
        let mut p = Publisher::new(PublishOpts { redact: Some(spec) }).unwrap();
        let out = p.event(kf(0, frame(page(), vec![], vec![])));
        let text = serde_json::to_string(&out).unwrap();
        assert!(!text.contains("4242"), "{text}");
        // A later text change on the redacted node is redacted too (selector matched earlier).
        let out = p.event(DcastEvent::new(9, EventPayload::Mut(MutEvent { epoch: 1, txt: vec![(5, "card 5555".into())], ..Default::default() })));
        assert!(!serde_json::to_string(&out).unwrap().contains("5555"));
        // Pattern rule on new text anywhere.
        let add = MutAdd { p: 2, prev: None, n: el(20, "p", &[], vec![DomNode::text(21, "call 1234-5678")]), extra: Default::default() };
        let out = p.event(DcastEvent::new(10, EventPayload::Mut(MutEvent { epoch: 1, add: vec![add], ..Default::default() })));
        let s = serde_json::to_string(&out).unwrap();
        assert!(!s.contains("1234-5678") && s.contains("[REDACTED]"), "{s}");
        // `remove` drops a mutation that only adds the removed element.
        let add = MutAdd { p: 2, prev: None, n: el(30, "div", &[("id", "gone")], vec![]), extra: Default::default() };
        assert!(p.event(DcastEvent::new(11, EventPayload::Mut(MutEvent { epoch: 1, add: vec![add], ..Default::default() }))).is_empty());
    }

    #[test]
    fn redaction_selectors_see_ancestors_of_nodes_added_later() {
        let spec: PatchSpec =
            serde_json::from_str(r##"{"ops":[{"op":"redact","selector":"#list label"},{"op":"redact","selector":".private"}]}"##).unwrap();
        let mut p = Publisher::new(PublishOpts { redact: Some(spec) }).unwrap();
        let tree = el(1, "html", &[], vec![el(2, "body", &[], vec![el(50, "ul", &[("id", "list")], vec![])])]);
        let mut wire = serde_json::to_string(&p.event(kf(0, frame(tree, vec![], vec![])))).unwrap();
        let mut send = |p: &mut Publisher, t: u64, m: MutEvent| wire.push_str(&serde_json::to_string(&p.event(DcastEvent::new(t, EventPayload::Mut(m)))).unwrap());
        // Matches only through an ancestor that the added subtree does not contain.
        let li = el(70, "li", &[], vec![el(71, "label", &[], vec![el(72, "span", &[], vec![DomNode::text(73, "Alice Secret")])])]);
        send(&mut p, 1, MutEvent { epoch: 1, add: vec![MutAdd { p: 50, prev: None, n: li, extra: Default::default() }], ..Default::default() });
        // Later text changes inside the matched node.
        send(&mut p, 2, MutEvent { epoch: 1, txt: vec![(73, "Bob Hidden".into())], ..Default::default() });
        // An existing element that starts matching (class added), then its text changes.
        send(&mut p, 3, MutEvent { epoch: 1, add: vec![MutAdd { p: 2, prev: None, n: el(60, "div", &[], vec![DomNode::text(61, "public")]), extra: Default::default() }], ..Default::default() });
        send(&mut p, 4, MutEvent { epoch: 1, attr: vec![(60, "class".into(), Some("private".into()))], txt: vec![(61, "Carol Private".into())], ..Default::default() });
        send(&mut p, 5, MutEvent { epoch: 1, txt: vec![(61, "Dave Private".into())], ..Default::default() });
        for secret in ["Alice", "Bob", "Carol", "Dave"] {
            assert!(!wire.contains(secret), "{secret} leaked: {wire}");
        }
        assert!(wire.contains("public"), "unmatched text is kept");
    }

    #[test]
    fn packs_known_assets_and_fixes_up_late_ones() {
        let mut p = Publisher::new(PublishOpts::default()).unwrap();
        let sheet = StyleSheetRecord { id: 50, css: "body{background:url(/bg.png)}".into(), media: None, disabled: None, adopted: None, extra: Default::default() };
        let out = p.event(kf(0, frame(page(), vec![sheet], vec![])));
        let f = kf_of(&out);
        // Unknown bytes: no URL, as the file packer's one URL rule has it, until they arrive.
        assert_eq!(attr(&f.tree, 6, "src"), None);
        assert!(!f.sheets[0].css.contains("bg.png"));

        let (asset, fix) = p.asset("http://site.test/a.png", "image/png", b"\x89PNG-a");
        let hash = asset.unwrap().hash;
        assert_eq!(fix.len(), 1);
        let EventPayload::Mut(m) = &fix[0].payload else { panic!() };
        assert_eq!(m.attr, vec![(6, "src".to_string(), Some(format!("dcast://a/{hash}")))]);

        let (asset, fix) = p.asset("http://site.test/bg.png", "image/png", b"\x89PNG-bg");
        let hash = asset.unwrap().hash;
        let EventPayload::Css(c) = &fix[0].payload else { panic!() };
        assert_eq!(c.sheet_id, Some(50));
        assert!(c.css.as_deref().unwrap().contains(&format!("dcast://a/{hash}")));
        // Resolved slots are dropped: the same bytes again add nothing.
        assert!(p.asset("http://site.test/bg.png", "image/png", b"\x89PNG-bg").1.is_empty());

        // Known before the reference: packed directly, no fix-up needed.
        let add = MutAdd { p: 2, prev: None, n: el(40, "img", &[("src", "a.png")], vec![]), extra: Default::default() };
        let out = p.event(DcastEvent::new(3, EventPayload::Mut(MutEvent { epoch: 1, add: vec![add], ..Default::default() })));
        assert!(serde_json::to_string(&out).unwrap().contains("dcast://a/"));
    }
}
