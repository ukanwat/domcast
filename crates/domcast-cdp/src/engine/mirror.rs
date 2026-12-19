//! One state read of the page DOM, built from a single `DOM.getDocument({depth:-1, pierce:true})`
//! result. Node ids are Blink `backendNodeId`s, stable for a node's lifetime, so successive
//! states can be diffed by id. Synthetic ids for nodes that only exist in the `.dcast` tree
//! (`#f` wrappers, stylesheet text) start at [`SYNTHETIC_ID_BASE`] and are stable per owner.

use domcast_format::{DomNode, FrameSnapshot, Namespace, ShadowMode};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};

pub(crate) const SYNTHETIC_ID_BASE: u32 = 2_000_000_000;

#[derive(Debug, Clone)]
pub(crate) enum Kind {
    Document { url: String },
    Doctype { name: String },
    Text(String),
    Comment(String),
    Element {
        tag: String,
        attrs: BTreeMap<String, String>,
        svg: bool,
        /// Shadow roots (open and closed; user-agent roots are never included).
        shadow: Vec<u32>,
        /// Same-process iframe document.
        content_doc: Option<u32>,
        /// Frame id of a frame owner (`<iframe>`): links an out-of-process child document.
        frame_id: Option<String>,
    },
    Shadow { mode: ShadowMode, adopted: Vec<String> },
}

#[derive(Debug, Clone)]
pub(crate) struct MNode {
    pub kind: Kind,
    pub parent: Option<u32>,
    pub children: Vec<u32>,
}

/// Per-node rendering facts the DOM tree does not carry (stylesheet text, snapshot values).
pub(crate) trait SerializeCtx {
    /// CSS text for a `<style>`/`<link rel=stylesheet>` owner element, if it owns a sheet.
    fn owned_sheet_css(&self, id: u32) -> Option<String>;
    /// `.dcast` sheet ids of adopted stylesheet ids.
    fn sheet_nums(&self, sheet_ids: &[String]) -> Vec<u32>;
    /// `currentSrc` of an `<img>` from `DOMSnapshot`.
    fn current_src(&self, id: u32) -> Option<String>;
    fn frame_vp(&self) -> domcast_format::Viewport;
    /// State of an out-of-process iframe document, by frame id.
    fn child_document(&self, _frame_id: &str) -> Option<&Mirror> {
        None
    }
    /// The custom element tag was not defined in the page when recorded.
    fn undefined_element(&self, _tag: &str) -> bool {
        false
    }
}

/// Stable synthetic ids, kept across state reads.
#[derive(Default)]
pub(crate) struct SynthIds {
    ids: HashMap<(u32, u8), u32>,
    next: u32,
}

impl SynthIds {
    fn get(&mut self, owner: u32, slot: u8) -> u32 {
        if self.next == 0 {
            self.next = SYNTHETIC_ID_BASE;
        }
        let next = &mut self.next;
        *self.ids.entry((owner, slot)).or_insert_with(|| {
            let id = *next;
            *next = next.saturating_add(1);
            id
        })
    }
}

const SYNTH_FRAME: u8 = 0;
const SYNTH_CSS_TEXT: u8 = 1;

#[derive(Default)]
pub(crate) struct Mirror {
    pub nodes: HashMap<u32, MNode>,
    pub root: Option<u32>,
    /// CDP `nodeId` -> `backendNodeId` for this read (for `DOM.getTopLayerElements`).
    pub by_node_id: HashMap<u64, u32>,
    /// Adopted stylesheet ids per document / shadow root.
    pub adopted: HashMap<u32, Vec<String>>,
    /// Order-sensitive hash of the structure (ids, types, names, values, attributes).
    pub hash: u64,
    /// Nodes whose children were cut off by the read's depth bound (to be grafted in).
    pub truncated: Vec<u32>,
}

impl Mirror {
    /// Builds a state from a `DOM.getDocument` root (ids = `backendNodeId`).
    pub fn from_document(root: &Value) -> Self {
        Self::from_document_mapped(root, &mut |b| b)
    }

    /// Builds a state with ids mapped from `backendNodeId` (child processes have their own id
    /// space, so their ids are remapped to stay unique in the combined tree).
    pub fn from_document_mapped(root: &Value, map: &mut dyn FnMut(u32) -> u32) -> Self {
        let mut m = Mirror::default();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        m.root = m.ingest(root, None, &mut h, map);
        m.hash = h.finish();
        m
    }

    fn ingest(&mut self, v: &Value, parent: Option<u32>, h: &mut impl Hasher, map: &mut dyn FnMut(u32) -> u32) -> Option<u32> {
        let id = map(v.get("backendNodeId")?.as_u64()? as u32);
        let node_type = v.get("nodeType").and_then(|t| t.as_u64()).unwrap_or(0);
        let kind = match node_type {
            1 => Kind::Element {
                tag: v
                    .get("localName")
                    .and_then(|s| s.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| str_field(v, "nodeName").to_ascii_lowercase()),
                attrs: parse_attrs(v),
                svg: v.get("isSVG").and_then(|b| b.as_bool()).unwrap_or(false),
                shadow: Vec::new(),
                content_doc: None,
                frame_id: v.get("frameId").and_then(|f| f.as_str()).map(|f| f.to_string()),
            },
            3 | 4 => Kind::Text(str_field(v, "nodeValue")),
            8 => Kind::Comment(str_field(v, "nodeValue")),
            9 => Kind::Document {
                url: str_field(v, "documentURL"),
            },
            10 => Kind::Doctype {
                name: str_field(v, "nodeName"),
            },
            11 => {
                let mode = match v.get("shadowRootType").and_then(|s| s.as_str()) {
                    Some("open") => ShadowMode::Open,
                    Some("closed") => ShadowMode::Closed,
                    // Plain fragments and user-agent shadow roots are not page content.
                    _ => return None,
                };
                Kind::Shadow {
                    mode,
                    adopted: adopted_ids(v),
                }
            }
            _ => return None,
        };
        let adopted = adopted_ids(v);
        adopted.hash(h);
        if !adopted.is_empty() {
            self.adopted.insert(id, adopted);
        }
        (id, parent, node_type).hash(h);
        for key in ["nodeName", "nodeValue"] {
            str_field(v, key).hash(h);
        }
        if let Some(a) = v.get("attributes") {
            a.to_string().hash(h);
        }
        if let Some(node_id) = v.get("nodeId").and_then(|n| n.as_u64()) {
            self.by_node_id.insert(node_id, id);
        }
        self.nodes.insert(
            id,
            MNode {
                kind,
                parent,
                children: Vec::new(),
            },
        );
        let declared = v.get("childNodeCount").and_then(|c| c.as_u64()).unwrap_or(0);
        if v.get("children").is_none() && declared > 0 && matches!(node_type, 1 | 9 | 11) {
            self.truncated.push(id);
        }
        let mut kids = Vec::new();
        for c in v.get("children").and_then(|c| c.as_array()).into_iter().flatten() {
            if let Some(cid) = self.ingest(c, Some(id), h, map) {
                kids.push(cid);
            }
        }
        let mut shadows = Vec::new();
        for s in v.get("shadowRoots").and_then(|s| s.as_array()).into_iter().flatten() {
            if let Some(sid) = self.ingest(s, Some(id), h, map) {
                shadows.push(sid);
            }
        }
        let content_doc = v.get("contentDocument").and_then(|d| self.ingest(d, Some(id), h, map));
        if let Some(n) = self.nodes.get_mut(&id) {
            n.children = kids;
            if let Kind::Element {
                shadow,
                content_doc: cd,
                ..
            } = &mut n.kind
            {
                *shadow = shadows;
                *cd = content_doc;
            }
        }
        Some(id)
    }

    /// Drops links to `frame_id` (a frame's own document must not nest itself).
    pub fn unlink_frame(&mut self, frame_id: &str) {
        for n in self.nodes.values_mut() {
            if let Kind::Element { frame_id: f @ Some(_), .. } = &mut n.kind
                && f.as_deref() == Some(frame_id)
            {
                *f = None;
            }
        }
    }

    /// Grafts a `DOM.describeNode` subtree onto the node it describes (which was cut off by
    /// the read's depth bound), folding it into the structure hash.
    pub fn graft(&mut self, v: &Value, map: &mut dyn FnMut(u32) -> u32) {
        let Some(id) = v.get("backendNodeId").and_then(|b| b.as_u64()).map(|b| map(b as u32)) else {
            return;
        };
        let parent = self.nodes.get(&id).and_then(|n| n.parent);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.ingest(v, parent, &mut h, map);
        self.hash = self.hash.rotate_left(7) ^ h.finish();
    }

    pub fn tag(&self, id: u32) -> Option<&str> {
        match &self.nodes.get(&id)?.kind {
            Kind::Element { tag, .. } => Some(tag),
            _ => None,
        }
    }

    pub fn attr(&self, id: u32, name: &str) -> Option<&str> {
        match &self.nodes.get(&id)?.kind {
            Kind::Element { attrs, .. } => attrs.get(name).map(|s| s.as_str()),
            _ => None,
        }
    }

    /// Adopted stylesheet ids of a document or shadow root (from `getDocument`).
    pub fn adopted_of(&self, id: u32) -> &[String] {
        self.adopted.get(&id).map(|v| v.as_slice()).unwrap_or_default()
    }

    /// True for `<style>` and `<link rel=stylesheet>`: rendered as one synthetic CSS text child.
    pub fn is_css_owner(&self, id: u32) -> bool {
        match self.nodes.get(&id).map(|n| &n.kind) {
            Some(Kind::Element { tag, svg: false, attrs, .. }) => {
                tag.eq_ignore_ascii_case("style")
                    || (tag.eq_ignore_ascii_case("link")
                        && attrs.get("rel").is_some_and(|r| {
                            r.to_ascii_lowercase().split_whitespace().any(|w| w == "stylesheet")
                        }))
            }
            _ => false,
        }
    }

    /// Light-DOM text of an element (used for `<style>` before its sheet is known).
    pub fn inline_text(&self, id: u32) -> String {
        let mut out = String::new();
        for c in self.nodes.get(&id).map(|n| n.children.as_slice()).unwrap_or_default() {
            if let Some(MNode { kind: Kind::Text(t), .. }) = self.nodes.get(c) {
                out.push_str(t);
            }
        }
        out
    }

    /// Element ancestors from `id` up to the root, crossing shadow boundaries.
    pub fn element_chain(&self, id: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut cur = Some(id);
        while let Some(c) = cur {
            let Some(n) = self.nodes.get(&c) else { break };
            if matches!(n.kind, Kind::Element { .. }) {
                out.push(c);
            }
            cur = n.parent;
        }
        out
    }

    pub fn document_url(&self) -> String {
        match self.root.and_then(|r| self.nodes.get(&r)).map(|n| &n.kind) {
            Some(Kind::Document { url }) => url.clone(),
            _ => String::new(),
        }
    }

    /// `<title>` text of the top document.
    pub fn title(&self) -> String {
        let Some(root) = self.root else {
            return String::new();
        };
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let Some(n) = self.nodes.get(&id) else { continue };
            match &n.kind {
                Kind::Element { tag, svg: false, .. } if tag == "title" => {
                    return self.inline_text(id).trim().to_string();
                }
                Kind::Element { tag, .. } if tag == "body" => continue,
                Kind::Element { .. } | Kind::Document { .. } => {
                    stack.extend(n.children.iter().rev().copied());
                }
                _ => {}
            }
        }
        String::new()
    }

    /// Distinct custom-element tag names (contain `-`, HTML namespace).
    pub fn custom_tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = self
            .nodes
            .values()
            .filter_map(|n| match &n.kind {
                Kind::Element { tag, svg: false, .. } if tag.contains('-') => Some(tag.to_ascii_lowercase()),
                _ => None,
            })
            .collect();
        tags.sort();
        tags.dedup();
        tags
    }

    /// All element ids with the given tag, sorted.
    pub fn elements_by_tag(&self, tag: &str) -> Vec<u32> {
        let mut ids: Vec<u32> = self
            .nodes
            .iter()
            .filter(|(_, n)| matches!(&n.kind, Kind::Element { tag: t, .. } if t.eq_ignore_ascii_case(tag)))
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Serializes the subtree at `id` into a `.dcast` tuple node.
    pub fn serialize(&self, id: u32, ctx: &dyn SerializeCtx, synth: &mut SynthIds, parent_ns: Option<Namespace>) -> Option<DomNode> {
        let node = self.nodes.get(&id)?;
        match &node.kind {
            Kind::Document { .. } => Some(DomNode::Element {
                id,
                tag: "#doc".into(),
                attrs: BTreeMap::new(),
                children: self.serialize_children(&node.children, ctx, synth, None),
                ns: None,
            }),
            Kind::Doctype { name } => Some(DomNode::Doctype { id, name: name.clone() }),
            Kind::Text(text) => Some(DomNode::Text { id, text: text.clone() }),
            Kind::Comment(text) => Some(DomNode::Comment { id, text: text.clone() }),
            Kind::Shadow { mode, adopted } => Some(DomNode::ShadowRoot {
                id,
                mode: *mode,
                sheets: ctx.sheet_nums(adopted),
                children: self.serialize_children(&node.children, ctx, synth, None),
            }),
            Kind::Element {
                tag,
                attrs,
                svg,
                shadow,
                content_doc,
                frame_id,
            } => {
                let lower = tag.to_ascii_lowercase();
                let ns = if *svg {
                    Some(Namespace::Svg)
                } else if lower == "math" || parent_ns == Some(Namespace::Math) {
                    Some(Namespace::Math)
                } else {
                    None
                };
                if self.is_css_owner(id) {
                    // Engine stylesheet truth replaces the owner's light DOM (and `<link href>`).
                    let css = ctx.owned_sheet_css(id).unwrap_or_else(|| {
                        if lower == "style" { self.inline_text(id) } else { String::new() }
                    });
                    let mut out_attrs = BTreeMap::new();
                    for key in ["media", "id", "nonce", "title"] {
                        if let Some(v) = attrs.get(key) {
                            out_attrs.insert(key.to_string(), v.clone());
                        }
                    }
                    return Some(DomNode::Element {
                        id,
                        tag: "style".into(),
                        attrs: out_attrs,
                        children: vec![DomNode::Text {
                            id: synth.get(id, SYNTH_CSS_TEXT),
                            text: css,
                        }],
                        ns: None,
                    });
                }
                let mut attrs = attrs.clone();
                if lower == "input"
                    && attrs.contains_key("value")
                    && is_sensitive(attrs.get("type").map(|s| s.as_str()), attrs.get("autocomplete").map(|s| s.as_str()))
                {
                    // Secrets never leave the engine, whichever form they take.
                    attrs.insert("value".into(), "••••".into());
                }
                if !svg && lower.contains('-') && ctx.undefined_element(&lower) {
                    // State for `:defined` (replays run no scripts; the player maps it).
                    attrs.insert("data-dc-undefined".into(), String::new());
                }
                if lower == "img"
                    && !svg
                    && let Some(src) = ctx.current_src(id).filter(|s| !s.is_empty())
                {
                    // The image Blink actually displays (srcset/picture already resolved).
                    attrs.insert("src".into(), src);
                    attrs.remove("srcset");
                    attrs.remove("sizes");
                }
                let mut children = Vec::new();
                for s in shadow {
                    if let Some(n) = self.serialize(*s, ctx, synth, None) {
                        children.push(n);
                    }
                }
                if let Some(doc_id) = content_doc {
                    if let Some(tree) = self.serialize(*doc_id, ctx, synth, None) {
                        let url = match self.nodes.get(doc_id).map(|n| &n.kind) {
                            Some(Kind::Document { url }) => url.clone(),
                            _ => String::new(),
                        };
                        children.push(DomNode::Frame {
                            id: synth.get(id, SYNTH_FRAME),
                            frame: Box::new(FrameSnapshot {
                                url,
                                title: String::new(),
                                vp: ctx.frame_vp(),
                                color_scheme: None,
                                scroll: [0.0, 0.0],
                                sheets: Vec::new(),
                                adopted_sheets: Vec::new(),
                                tree,
                                inputs: Vec::new(),
                                top_layer: Vec::new(),
                                scrollbar: None,
                                opaque: Vec::new(),
                            }),
                        });
                    }
                } else if let Some(child) = frame_id.as_deref().and_then(|f| ctx.child_document(f))
                    && let Some(child_root) = child.root
                    && let Some(tree) = child.serialize(child_root, ctx, synth, None)
                {
                    // Out-of-process iframe: its own target's state, nested like a same-process one.
                    children.push(DomNode::Frame {
                        id: synth.get(id, SYNTH_FRAME),
                        frame: Box::new(FrameSnapshot {
                            url: child.document_url(),
                            title: String::new(),
                            vp: ctx.frame_vp(),
                            color_scheme: None,
                            scroll: [0.0, 0.0],
                            sheets: Vec::new(),
                            adopted_sheets: Vec::new(),
                            tree,
                            inputs: Vec::new(),
                            top_layer: Vec::new(),
                            scrollbar: None,
                            opaque: Vec::new(),
                        }),
                    });
                } else {
                    children.extend(self.serialize_children(&node.children, ctx, synth, ns));
                }
                Some(DomNode::Element {
                    id,
                    tag: tag.clone(),
                    attrs,
                    children,
                    ns,
                })
            }
        }
    }

    fn serialize_children(&self, ids: &[u32], ctx: &dyn SerializeCtx, synth: &mut SynthIds, ns: Option<Namespace>) -> Vec<DomNode> {
        ids.iter().filter_map(|c| self.serialize(*c, ctx, synth, ns)).collect()
    }

    /// Short CSS selector for a click target (`#id`, else a `tag:nth-of-type` path).
    pub fn selector_for(&self, id: u32) -> Option<String> {
        let mut parts = Vec::new();
        let mut cur = Some(id);
        while let Some(c) = cur {
            let n = self.nodes.get(&c)?;
            let Kind::Element { tag, attrs, .. } = &n.kind else {
                break;
            };
            if let Some(eid) = attrs.get("id").filter(|v| is_simple_ident(v)) {
                parts.push(format!("#{eid}"));
                break;
            }
            let lower = tag.to_ascii_lowercase();
            if lower == "html" || lower == "body" {
                parts.push(lower);
                break;
            }
            let siblings: Vec<u32> = n
                .parent
                .and_then(|p| self.nodes.get(&p))
                .map(|p| {
                    p.children
                        .iter()
                        .copied()
                        .filter(|s| self.tag(*s).is_some_and(|t| t.eq_ignore_ascii_case(tag)))
                        .collect()
                })
                .unwrap_or_default();
            if siblings.len() > 1 {
                let idx = siblings.iter().position(|s| *s == c).unwrap_or(0) + 1;
                parts.push(format!("{lower}:nth-of-type({idx})"));
            } else {
                parts.push(lower);
            }
            if parts.len() >= 5 {
                break;
            }
            cur = n.parent;
        }
        if parts.is_empty() {
            return None;
        }
        parts.reverse();
        Some(parts.join(" > "))
    }

    /// Accessible-ish label: `aria-label`, `alt`, `title`, `placeholder` or trimmed text.
    pub fn label_for(&self, id: u32) -> Option<String> {
        for key in ["aria-label", "alt", "title", "placeholder"] {
            if let Some(v) = self.attr(id, key).map(str::trim).filter(|v| !v.is_empty()) {
                return Some(truncate(v, 80));
            }
        }
        let mut text = String::new();
        self.collect_text(id, &mut text, 0);
        let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
        (!collapsed.is_empty()).then(|| truncate(&collapsed, 80))
    }

    fn collect_text(&self, id: u32, out: &mut String, depth: usize) {
        if depth > 12 || out.len() > 200 {
            return;
        }
        let Some(n) = self.nodes.get(&id) else { return };
        match &n.kind {
            Kind::Text(t) => {
                out.push_str(t);
                out.push(' ');
            }
            Kind::Element { tag, .. } if matches!(tag.as_str(), "script" | "style" | "noscript") => {}
            Kind::Element { .. } | Kind::Shadow { .. } => {
                for c in &n.children {
                    self.collect_text(*c, out, depth + 1);
                }
            }
            _ => {}
        }
    }
}

/// Whether an input's `type`/`autocomplete` mark it sensitive (password, payment card, one-time
/// code): its value is masked in the tree attribute and in live values alike.
pub(crate) fn is_sensitive(ty: Option<&str>, autocomplete: Option<&str>) -> bool {
    if ty.is_some_and(|t| t.eq_ignore_ascii_case("password")) {
        return true;
    }
    autocomplete.is_some_and(|ac| {
        ac.split_whitespace().any(|tok| {
            let tok = tok.to_ascii_lowercase();
            tok.starts_with("cc-") || matches!(tok.as_str(), "one-time-code" | "current-password" | "new-password")
        })
    })
}

/// Adopted stylesheet ids of a document or shadow-root `DOM.Node`.
pub(crate) fn adopted_ids(v: &Value) -> Vec<String> {
    v.get("adoptedStyleSheets")
        .and_then(|a| a.as_array())
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(|s| s.to_string()))
        .collect()
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max - 1).collect();
        t.push('…');
        t
    }
}

fn is_simple_ident(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(|c: char| c.is_ascii_digit())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key).and_then(|s| s.as_str()).unwrap_or("").to_string()
}

fn parse_attrs(v: &Value) -> BTreeMap<String, String> {
    let mut attrs = BTreeMap::new();
    if let Some(arr) = v.get("attributes").and_then(|a| a.as_array()) {
        for pair in arr.chunks(2) {
            if let [k, val] = pair
                && let (Some(k), Some(val)) = (k.as_str(), val.as_str())
            {
                attrs.insert(k.to_string(), val.to_string());
            }
        }
    }
    attrs
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoCtx;
    impl SerializeCtx for NoCtx {
        fn owned_sheet_css(&self, _: u32) -> Option<String> {
            None
        }
        fn sheet_nums(&self, _: &[String]) -> Vec<u32> {
            Vec::new()
        }
        fn current_src(&self, _: u32) -> Option<String> {
            None
        }
        fn frame_vp(&self) -> domcast_format::Viewport {
            domcast_format::Viewport { w: 800, h: 600, dpr: 1.0 }
        }
    }

    fn doc(text: &str) -> Value {
        serde_json::from_str(&format!(r##"{{"nodeId":1,"backendNodeId":10,"nodeType":9,"nodeName":"#document","documentURL":"https://x.test/","children":[
            {{"nodeId":2,"backendNodeId":20,"nodeType":1,"localName":"html","nodeName":"HTML","children":[
                {{"nodeId":3,"backendNodeId":30,"nodeType":1,"localName":"body","nodeName":"BODY","children":[
                    {{"nodeId":4,"backendNodeId":40,"nodeType":1,"localName":"style","nodeName":"STYLE","attributes":["media","screen"],"children":[
                        {{"nodeId":5,"backendNodeId":50,"nodeType":3,"nodeValue":"p{{color:red}}"}}]}},
                    {{"nodeId":6,"backendNodeId":60,"nodeType":1,"localName":"div","nodeName":"DIV","attributes":["id","host"],"children":[],
                     "shadowRoots":[{{"nodeId":7,"backendNodeId":70,"nodeType":11,"shadowRootType":"closed","adoptedStyleSheets":["s-1"],"children":[
                        {{"nodeId":8,"backendNodeId":80,"nodeType":3,"nodeValue":"{text}"}}]}}]}}
                ]}}]}}]}}"##)).unwrap()
    }

    #[test]
    fn mirrors_closed_shadow_css_owner_by_backend_id() {
        let m = Mirror::from_document(&doc("secret"));
        assert_eq!(m.root, Some(10));
        assert_eq!(m.adopted_of(70), ["s-1".to_string()]);
        assert_eq!(m.by_node_id.get(&8), Some(&80));
        let tree = m.serialize(10, &NoCtx, &mut SynthIds::default(), None).unwrap();
        let json = serde_json::to_string(&tree).unwrap();
        assert!(json.contains(r##"[70,"#s","closed""##), "{json}");
        assert!(json.contains("p{color:red}"));
        assert!(json.contains(r#""style",{"media":"screen"}"#), "{json}");
        assert_eq!(m.element_chain(80), vec![60, 30, 20]);
    }

    #[test]
    fn sensitive_fields_are_recognised() {
        assert!(is_sensitive(Some("password"), None));
        assert!(is_sensitive(Some("text"), Some("cc-number")));
        assert!(is_sensitive(None, Some("section-pay billing cc-csc")));
        assert!(is_sensitive(Some("text"), Some("one-time-code")));
        assert!(!is_sensitive(Some("email"), Some("email")));
    }

    #[test]
    fn structure_hash_tracks_content() {
        let a = Mirror::from_document(&doc("one")).hash;
        assert_eq!(a, Mirror::from_document(&doc("one")).hash);
        assert_ne!(a, Mirror::from_document(&doc("two")).hash);
    }
}
