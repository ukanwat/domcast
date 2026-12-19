//! Engine-side mirror of the page DOM, built only from CDP `DOM.*` data (`getDocument`,
//! `childNodeInserted`, `setChildNodes`, ...). Node ids are CDP `nodeId`s; synthetic ids for
//! nodes that exist only in the `.dcast` tree (`#f` wrappers, stylesheet text) start at
//! [`SYNTHETIC_ID_BASE`].

use domcast_format::{DomNode, FrameSnapshot, Namespace, ShadowMode};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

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
        /// Shadow roots (open and closed; user-agent roots are never mirrored).
        shadow: Vec<u32>,
        /// Same-process iframe document.
        content_doc: Option<u32>,
    },
    Shadow { mode: ShadowMode },
}

#[derive(Debug, Clone)]
pub(crate) struct MNode {
    pub kind: Kind,
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    pub backend: u32,
    /// CDP reported more children than it sent; `DOM.requestChildNodes` is needed.
    pub incomplete: bool,
}

/// Per-node rendering facts the mirror does not own (stylesheet text, snapshot values).
pub(crate) trait SerializeCtx {
    /// CSS text for a `<style>`/`<link rel=stylesheet>` owner element, if it owns a sheet.
    fn owned_sheet_css(&self, backend: u32) -> Option<String>;
    /// Adopted sheet ids (numeric, `.dcast`) of a document or shadow root node.
    fn adopted_sheet_nums(&self, node_id: u32) -> Vec<u32>;
    /// `currentSrc` of an `<img>` from `DOMSnapshot`.
    fn current_src(&self, backend: u32) -> Option<String>;
    fn frame_vp(&self) -> domcast_format::Viewport;
}

#[derive(Default)]
pub(crate) struct Mirror {
    pub nodes: HashMap<u32, MNode>,
    pub root: Option<u32>,
    pub by_backend: HashMap<u32, u32>,
    /// Synthetic ids: `#f` wrapper per iframe element, stylesheet text node per owner element.
    synth: HashMap<(u32, u8), u32>,
    next_synth: u32,
}

const SYNTH_FRAME: u8 = 0;
const SYNTH_CSS_TEXT: u8 = 1;

impl Mirror {
    pub fn new() -> Self {
        Self {
            next_synth: SYNTHETIC_ID_BASE,
            ..Default::default()
        }
    }

    pub fn clear(&mut self) {
        self.nodes.clear();
        self.by_backend.clear();
        self.root = None;
    }

    pub fn synthetic_id(&mut self, owner: u32, slot: u8) -> u32 {
        if let Some(id) = self.synth.get(&(owner, slot)) {
            return *id;
        }
        let id = self.next_synth;
        self.next_synth = self.next_synth.saturating_add(1);
        self.synth.insert((owner, slot), id);
        id
    }

    pub fn css_text_id(&mut self, owner: u32) -> u32 {
        self.synthetic_id(owner, SYNTH_CSS_TEXT)
    }

    /// Replaces the whole mirror with a `DOM.getDocument` root. Returns incomplete node ids.
    pub fn set_document(&mut self, root: &Value) -> Vec<u32> {
        self.clear();
        let mut incomplete = Vec::new();
        self.root = self.ingest(root, None, &mut incomplete);
        incomplete
    }

    /// Parses a CDP `DOM.Node` (recursively) into the mirror. Returns its id.
    pub fn ingest(&mut self, v: &Value, parent: Option<u32>, incomplete: &mut Vec<u32>) -> Option<u32> {
        let id = v.get("nodeId")?.as_u64()? as u32;
        let backend = v.get("backendNodeId").and_then(|b| b.as_u64()).unwrap_or(0) as u32;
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
            },
            3 | 4 => Kind::Text(str_field(v, "nodeValue")),
            8 => Kind::Comment(str_field(v, "nodeValue")),
            9 => Kind::Document {
                url: v
                    .get("documentURL")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_string(),
            },
            10 => Kind::Doctype {
                name: str_field(v, "nodeName"),
            },
            11 => {
                let mode = match v.get("shadowRootType").and_then(|s| s.as_str()) {
                    Some("open") => ShadowMode::Open,
                    Some("closed") => ShadowMode::Closed,
                    // Plain fragments and user-agent shadow roots are not rendered content.
                    _ => return None,
                };
                Kind::Shadow { mode }
            }
            _ => return None,
        };

        if let Some(old) = self.nodes.get(&id).cloned() {
            self.remove_subtree_inner(id, &old);
        }

        let children_v = v.get("children").and_then(|c| c.as_array());
        let declared = v.get("childNodeCount").and_then(|c| c.as_u64()).unwrap_or(0) as usize;
        let mut node = MNode {
            kind,
            parent,
            children: Vec::new(),
            backend,
            incomplete: false,
        };
        if matches!(node.kind, Kind::Element { .. } | Kind::Document { .. } | Kind::Shadow { .. })
            && children_v.is_none()
            && declared > 0
        {
            node.incomplete = true;
            incomplete.push(id);
        }
        self.nodes.insert(id, node);
        if backend != 0 {
            self.by_backend.insert(backend, id);
        }

        let mut kids = Vec::new();
        for c in children_v.into_iter().flatten() {
            if let Some(cid) = self.ingest(c, Some(id), incomplete) {
                kids.push(cid);
            }
        }
        let mut shadows = Vec::new();
        for s in v
            .get("shadowRoots")
            .and_then(|s| s.as_array())
            .into_iter()
            .flatten()
        {
            if let Some(sid) = self.ingest(s, Some(id), incomplete) {
                shadows.push(sid);
            }
        }
        let content_doc = v
            .get("contentDocument")
            .and_then(|d| self.ingest(d, Some(id), incomplete));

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

    /// `DOM.childNodeInserted`: inserts after `prev` (0 = first child).
    pub fn insert(&mut self, parent: u32, prev: u32, v: &Value, incomplete: &mut Vec<u32>) -> Option<u32> {
        if !self.nodes.contains_key(&parent) {
            return None;
        }
        let id = self.ingest(v, Some(parent), incomplete)?;
        let p = self.nodes.get_mut(&parent)?;
        p.children.retain(|c| *c != id);
        let pos = if prev == 0 {
            0
        } else {
            p.children
                .iter()
                .position(|c| *c == prev)
                .map(|i| i + 1)
                .unwrap_or(p.children.len())
        };
        p.children.insert(pos, id);
        Some(id)
    }

    /// `DOM.setChildNodes`: replaces all children of `parent`. Returns (removed, added).
    pub fn set_children(
        &mut self,
        parent: u32,
        nodes: &[Value],
        incomplete: &mut Vec<u32>,
    ) -> (Vec<u32>, Vec<u32>) {
        let Some(old) = self.nodes.get(&parent).map(|p| p.children.clone()) else {
            return (Vec::new(), Vec::new());
        };
        for c in &old {
            self.remove(*c);
        }
        let mut added = Vec::new();
        for v in nodes {
            if let Some(id) = self.ingest(v, Some(parent), incomplete) {
                added.push(id);
            }
        }
        if let Some(p) = self.nodes.get_mut(&parent) {
            p.children = added.clone();
            p.incomplete = false;
        }
        (old, added)
    }

    pub fn push_shadow(&mut self, host: u32, v: &Value, incomplete: &mut Vec<u32>) -> Option<u32> {
        if !self.nodes.contains_key(&host) {
            return None;
        }
        let id = self.ingest(v, Some(host), incomplete)?;
        if let Some(MNode {
            kind: Kind::Element { shadow, .. },
            ..
        }) = self.nodes.get_mut(&host)
        {
            shadow.retain(|s| *s != id);
            shadow.push(id);
        }
        Some(id)
    }

    /// Removes a node and its subtree; returns false if unknown.
    pub fn remove(&mut self, id: u32) -> bool {
        let Some(node) = self.nodes.get(&id).cloned() else {
            return false;
        };
        if let Some(pid) = node.parent
            && let Some(p) = self.nodes.get_mut(&pid)
        {
            p.children.retain(|c| *c != id);
            if let Kind::Element {
                shadow,
                content_doc,
                ..
            } = &mut p.kind
            {
                shadow.retain(|s| *s != id);
                if *content_doc == Some(id) {
                    *content_doc = None;
                }
            }
        }
        self.remove_subtree_inner(id, &node);
        true
    }

    fn remove_subtree_inner(&mut self, id: u32, node: &MNode) {
        let mut stack: Vec<u32> = node.children.clone();
        if let Kind::Element {
            shadow,
            content_doc,
            ..
        } = &node.kind
        {
            stack.extend(shadow.iter().copied());
            stack.extend(content_doc.iter().copied());
        }
        self.nodes.remove(&id);
        if self.by_backend.get(&node.backend) == Some(&id) {
            self.by_backend.remove(&node.backend);
        }
        while let Some(c) = stack.pop() {
            if let Some(n) = self.nodes.remove(&c) {
                if self.by_backend.get(&n.backend) == Some(&c) {
                    self.by_backend.remove(&n.backend);
                }
                stack.extend(n.children.iter().copied());
                if let Kind::Element {
                    shadow,
                    content_doc,
                    ..
                } = &n.kind
                {
                    stack.extend(shadow.iter().copied());
                    stack.extend(content_doc.iter().copied());
                }
            }
        }
    }

    pub fn set_attr(&mut self, id: u32, name: &str, value: Option<&str>) -> bool {
        if let Some(MNode {
            kind: Kind::Element { attrs, .. },
            ..
        }) = self.nodes.get_mut(&id)
        {
            match value {
                Some(v) => {
                    attrs.insert(name.to_string(), v.to_string());
                }
                None => {
                    attrs.remove(name);
                }
            }
            return true;
        }
        false
    }

    pub fn set_text(&mut self, id: u32, text: &str) -> bool {
        match self.nodes.get_mut(&id).map(|n| &mut n.kind) {
            Some(Kind::Text(t)) | Some(Kind::Comment(t)) => {
                *t = text.to_string();
                true
            }
            _ => false,
        }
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

    /// True for `<style>` and `<link rel=stylesheet>`: rendered as one synthetic CSS text child.
    pub fn is_css_owner(&self, id: u32) -> bool {
        match self.tag(id) {
            Some(t) if t.eq_ignore_ascii_case("style") => self.in_html_ns(id),
            Some(t) if t.eq_ignore_ascii_case("link") => self
                .attr(id, "rel")
                .is_some_and(|r| r.to_ascii_lowercase().split_whitespace().any(|w| w == "stylesheet")),
            _ => false,
        }
    }

    fn in_html_ns(&self, id: u32) -> bool {
        !matches!(self.nodes.get(&id).map(|n| &n.kind), Some(Kind::Element { svg: true, .. }))
    }

    /// Whether inserts under `parent` are invisible in the `.dcast` tree (CSS owners, iframes
    /// that show their content document).
    pub fn hides_children(&self, parent: u32) -> bool {
        self.is_css_owner(parent)
            || matches!(
                self.nodes.get(&parent).map(|n| &n.kind),
                Some(Kind::Element {
                    content_doc: Some(_),
                    ..
                })
            )
    }

    /// Light-DOM text content of a `<style>` element (used until its CSSOM sheet is known).
    pub fn inline_text(&self, id: u32) -> String {
        let mut out = String::new();
        if let Some(n) = self.nodes.get(&id) {
            for c in &n.children {
                if let Some(MNode {
                    kind: Kind::Text(t),
                    ..
                }) = self.nodes.get(c)
                {
                    out.push_str(t);
                }
            }
        }
        out
    }

    /// Current CSS text for an owner element.
    pub fn css_for_owner(&self, id: u32, ctx: &dyn SerializeCtx) -> String {
        let backend = self.nodes.get(&id).map(|n| n.backend).unwrap_or(0);
        ctx.owned_sheet_css(backend).unwrap_or_else(|| {
            if self.tag(id).is_some_and(|t| t.eq_ignore_ascii_case("style")) {
                self.inline_text(id)
            } else {
                String::new()
            }
        })
    }

    /// Previous sibling that appears in the `.dcast` tree, for `mut.add[].prev`.
    pub fn prev_sibling(&self, id: u32) -> Option<u32> {
        let p = self.nodes.get(&self.nodes.get(&id)?.parent?)?;
        let idx = p.children.iter().position(|c| *c == id)?;
        idx.checked_sub(1).map(|i| p.children[i])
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

    /// All element ids with the given tag (document order not guaranteed).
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

    /// Serializes a node subtree into a `.dcast` tuple node.
    pub fn serialize(&mut self, id: u32, ctx: &dyn SerializeCtx, parent_ns: Option<Namespace>) -> Option<DomNode> {
        let node = self.nodes.get(&id)?.clone();
        match node.kind {
            Kind::Document { .. } => {
                let children = self.serialize_children(&node.children, ctx, None);
                Some(DomNode::Element {
                    id,
                    tag: "#doc".into(),
                    attrs: BTreeMap::new(),
                    children,
                    ns: None,
                })
            }
            Kind::Doctype { name } => Some(DomNode::Doctype { id, name }),
            Kind::Text(text) => Some(DomNode::Text { id, text }),
            Kind::Comment(text) => Some(DomNode::Comment { id, text }),
            Kind::Shadow { mode } => Some(DomNode::ShadowRoot {
                id,
                mode,
                sheets: ctx.adopted_sheet_nums(id),
                children: self.serialize_children(&node.children, ctx, None),
            }),
            Kind::Element {
                tag,
                mut attrs,
                svg,
                shadow,
                content_doc,
            } => {
                let lower = tag.to_ascii_lowercase();
                let ns = if svg {
                    Some(Namespace::Svg)
                } else if lower == "math" || parent_ns == Some(Namespace::Math) {
                    Some(Namespace::Math)
                } else {
                    None
                };

                if self.is_css_owner(id) {
                    // Engine stylesheet truth replaces the owner's light DOM (and `<link href>`).
                    let css = self.css_for_owner(id, ctx);
                    let text_id = self.css_text_id(id);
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
                        children: vec![DomNode::Text { id: text_id, text: css }],
                        ns: None,
                    });
                }

                if lower == "img"
                    && !svg
                    && let Some(src) = ctx.current_src(node.backend)
                    && !src.is_empty()
                {
                    // The image Blink actually displays (srcset/picture already resolved).
                    attrs.insert("src".into(), src);
                    attrs.remove("srcset");
                    attrs.remove("sizes");
                }

                let mut children = Vec::new();
                for s in &shadow {
                    if let Some(n) = self.serialize(*s, ctx, None) {
                        children.push(n);
                    }
                }
                if let Some(doc_id) = content_doc {
                    let frame_id = self.synthetic_id(id, SYNTH_FRAME);
                    if let Some(tree) = self.serialize(doc_id, ctx, None) {
                        let url = match self.nodes.get(&doc_id).map(|n| &n.kind) {
                            Some(Kind::Document { url }) => url.clone(),
                            _ => String::new(),
                        };
                        children.push(DomNode::Frame {
                            id: frame_id,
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
                            }),
                        });
                    }
                } else {
                    children.extend(self.serialize_children(&node.children, ctx, ns));
                }
                Some(DomNode::Element {
                    id,
                    tag,
                    attrs,
                    children,
                    ns,
                })
            }
        }
    }

    fn serialize_children(&mut self, ids: &[u32], ctx: &dyn SerializeCtx, ns: Option<Namespace>) -> Vec<DomNode> {
        ids.iter()
            .filter_map(|c| self.serialize(*c, ctx, ns))
            .collect()
    }

    pub fn ns_of(&self, id: u32) -> Option<Namespace> {
        match self.nodes.get(&id).map(|n| &n.kind) {
            Some(Kind::Element { svg: true, .. }) => Some(Namespace::Svg),
            Some(Kind::Element { tag, .. }) if tag.eq_ignore_ascii_case("math") => Some(Namespace::Math),
            _ => None,
        }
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

    /// Accessible-ish label: `aria-label`, `alt`, `title`, `value` or trimmed text.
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
    use serde_json::json;

    struct NoCtx;
    impl SerializeCtx for NoCtx {
        fn owned_sheet_css(&self, _: u32) -> Option<String> {
            None
        }
        fn adopted_sheet_nums(&self, _: u32) -> Vec<u32> {
            Vec::new()
        }
        fn current_src(&self, _: u32) -> Option<String> {
            None
        }
        fn frame_vp(&self) -> domcast_format::Viewport {
            domcast_format::Viewport { w: 800, h: 600, dpr: 1.0 }
        }
    }

    fn doc() -> Value {
        serde_json::from_str(r##"{"nodeId":1,"backendNodeId":1,"nodeType":9,"nodeName":"#document","documentURL":"https://x.test/","childNodeCount":1,"children":[
            {"nodeId":2,"backendNodeId":2,"nodeType":1,"localName":"html","nodeName":"HTML","childNodeCount":1,"children":[
                {"nodeId":3,"backendNodeId":3,"nodeType":1,"localName":"body","nodeName":"BODY","childNodeCount":2,"children":[
                    {"nodeId":4,"backendNodeId":4,"nodeType":1,"localName":"style","nodeName":"STYLE","attributes":["media","screen"],"childNodeCount":1,"children":[
                        {"nodeId":5,"backendNodeId":5,"nodeType":3,"nodeValue":"p{color:red}"}]},
                    {"nodeId":6,"backendNodeId":6,"nodeType":1,"localName":"div","nodeName":"DIV","attributes":["id","host"],"childNodeCount":0,"children":[],
                     "shadowRoots":[{"nodeId":7,"backendNodeId":7,"nodeType":11,"shadowRootType":"closed","childNodeCount":1,"children":[
                        {"nodeId":8,"backendNodeId":8,"nodeType":3,"nodeValue":"secret"}]}]}
                ]}]}]}"##).unwrap()
    }

    #[test]
    fn mirrors_closed_shadow_and_css_owner() {
        let mut m = Mirror::new();
        assert!(m.set_document(&doc()).is_empty());
        let tree = m.serialize(1, &NoCtx, None).unwrap();
        let json = serde_json::to_string(&tree).unwrap();
        assert!(json.contains(r##""#s","closed""##), "{json}");
        assert!(json.contains("p{color:red}"));
        assert!(json.contains(r#""style",{"media":"screen"}"#), "{json}");
    }

    #[test]
    fn insert_remove_and_incomplete_children() {
        let mut m = Mirror::new();
        m.set_document(&doc());
        let mut inc = Vec::new();
        let id = m
            .insert(3, 6, &json!({"nodeId":9,"backendNodeId":9,"nodeType":1,"localName":"section","nodeName":"SECTION","childNodeCount":2}), &mut inc)
            .unwrap();
        assert_eq!(id, 9);
        assert_eq!(inc, vec![9]);
        assert_eq!(m.prev_sibling(9), Some(6));
        let (_, added) = m.set_children(9, &[json!({"nodeId":10,"backendNodeId":10,"nodeType":3,"nodeValue":"a"}), json!({"nodeId":11,"backendNodeId":11,"nodeType":3,"nodeValue":"b"})], &mut inc);
        assert_eq!(added, vec![10, 11]);
        assert!(m.remove(9));
        assert!(!m.nodes.contains_key(&10));
        assert_eq!(m.element_chain(8), vec![6, 3, 2]);
    }
}
