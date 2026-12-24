use crate::codec::{DcastArchive, DcastError, Result};
use crate::depth::{CLIPPED_ATTR, MAX_DOM_DEPTH, clip_tree, tree_height};
use crate::sanitize::{
    css_has_forbidden_uri, extract_css_urls, has_forbidden_uri,
    is_forbidden_attr, is_forbidden_meta, is_forbidden_tag, is_uri_attr,
};
use crate::schema::{
    ASSET_URL_PREFIX, Annotation, ColorScheme, CssOp, DcastDocument, DcastEvent, DomNode, EventPayload,
    FORMAT_VERSION, FrameSnapshot, InputState, Locator, LogEvent, LogLevel, MarkerEntry, Namespace,
    NavKind, NetEvent, PageEntry, PtrKind, ShadowMode, StyleSheetRecord, TopLayerState, Viewport,
};
use crate::selector::{ElementView, SelectorList};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Flattened virtual DOM node stored inside `VirtualDom`.
#[derive(Debug, Clone)]
pub enum VNode {
    Doctype {
        id: u32,
        name: String,
        parent: Option<u32>,
    },
    Text {
        id: u32,
        text: String,
        parent: Option<u32>,
    },
    Comment {
        id: u32,
        text: String,
        parent: Option<u32>,
    },
    ShadowRoot {
        id: u32,
        mode: ShadowMode,
        sheets: Vec<u32>,
        children: Vec<u32>,
        parent: Option<u32>,
    },
    Frame {
        id: u32,
        frame: Box<FrameSnapshot>,
        parent: Option<u32>,
    },
    Element {
        id: u32,
        tag: String,
        attrs: BTreeMap<String, String>,
        children: Vec<u32>,
        ns: Option<Namespace>,
        parent: Option<u32>,
    },
}

impl VNode {
    pub fn id(&self) -> u32 {
        match self {
            VNode::Doctype { id, .. }
            | VNode::Text { id, .. }
            | VNode::Comment { id, .. }
            | VNode::ShadowRoot { id, .. }
            | VNode::Frame { id, .. }
            | VNode::Element { id, .. } => *id,
        }
    }

    pub fn parent(&self) -> Option<u32> {
        match self {
            VNode::Doctype { parent, .. }
            | VNode::Text { parent, .. }
            | VNode::Comment { parent, .. }
            | VNode::ShadowRoot { parent, .. }
            | VNode::Frame { parent, .. }
            | VNode::Element { parent, .. } => *parent,
        }
    }

    pub fn set_parent(&mut self, p: Option<u32>) {
        match self {
            VNode::Doctype { parent, .. }
            | VNode::Text { parent, .. }
            | VNode::Comment { parent, .. }
            | VNode::ShadowRoot { parent, .. }
            | VNode::Frame { parent, .. }
            | VNode::Element { parent, .. } => *parent = p,
        }
    }

    pub fn children(&self) -> Option<&[u32]> {
        match self {
            VNode::Element { children, .. } | VNode::ShadowRoot { children, .. } => {
                Some(children.as_slice())
            }
            _ => None,
        }
    }

    pub fn children_mut(&mut self) -> Option<&mut Vec<u32>> {
        match self {
            VNode::Element { children, .. } | VNode::ShadowRoot { children, .. } => Some(children),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CursorState {
    pub x: f64,
    pub y: f64,
    pub down: bool,
    pub target_id: Option<u32>,
    pub sel: Option<String>,
    pub label: Option<String>,
    pub hover: Vec<u32>,
    pub focus: Option<u32>,
}

/// Reconstructed virtual DOM state at a point in time.
#[derive(Debug, Clone)]
pub struct VirtualDom {
    pub epoch: u32,
    pub url: String,
    pub title: String,
    pub vp: Viewport,
    pub color_scheme: ColorScheme,
    /// The recorded scrollbars (see [`FrameSnapshot::scrollbars`]).
    pub scrollbar: Option<u32>,
    pub scrollbars: Option<crate::schema::Scrollbars>,
    pub scroll: [f64; 2],
    pub scroll_map: BTreeMap<u32, (f64, f64)>,
    /// Box sizes of `content-visibility: auto` elements (`FrameSnapshot::sizes`).
    pub sizes: BTreeMap<u32, (f64, f64)>,
    /// Running CSS animations by (element, name): (start, rate) (`FrameSnapshot::anims`).
    pub anims: BTreeMap<(u32, String), (f64, f64)>,
    /// Latest transition per (element, property) (`FrameSnapshot::trans`).
    pub trans: BTreeMap<(u32, String), crate::Transition>,
    /// Computed box styles of each `<video>` (`FrameSnapshot::vstyle`).
    pub vstyle: BTreeMap<u32, String>,
    /// Platform fonts (`FrameSnapshot::fonts`).
    pub fonts: Option<String>,
    /// Loaded web font families (`FrameSnapshot::webfonts`).
    pub webfonts: Vec<String>,
    pub sheets: BTreeMap<u32, StyleSheetRecord>,
    pub adopted_sheets: Vec<u32>,
    pub root_id: u32,
    pub nodes: BTreeMap<u32, VNode>,
    pub inputs: BTreeMap<u32, InputState>,
    pub top_layer: Vec<TopLayerState>,
    pub cursor: Option<CursorState>,
    pub canvas_assets: BTreeMap<u32, (String, u32, u32)>,
    pub logs: Vec<(u64, LogEvent)>,
    pub net: Vec<(u64, NetEvent)>,
}

impl VirtualDom {
    pub fn from_frame(epoch: u32, frame: &FrameSnapshot) -> Self {
        let mut nodes = BTreeMap::new();
        let root_id = frame.tree.id();
        insert_dom_node(&mut nodes, &frame.tree, None);

        let mut sheets = BTreeMap::new();
        for s in &frame.sheets {
            sheets.insert(s.id, s.clone());
        }
        let mut inputs = BTreeMap::new();
        for inp in &frame.inputs {
            inputs.insert(inp.id, inp.clone());
        }
        let mut scroll_map = BTreeMap::new();
        scroll_map.insert(0, (frame.scroll[0], frame.scroll[1]));

        Self {
            epoch,
            url: frame.url.clone(),
            title: frame.title.clone(),
            vp: frame.vp.clone(),
            color_scheme: frame.color_scheme.unwrap_or_default(),
            scrollbar: frame.scrollbar,
            scrollbars: frame.scrollbars,
            scroll: frame.scroll,
            scroll_map,
            sizes: frame.sizes.iter().map(|(id, w, h)| (*id, (*w, *h))).collect(),
            anims: frame.anims.iter().map(|(id, n, t, r)| ((*id, n.clone()), (*t, *r))).collect(),
            trans: frame.trans.iter().map(|tr| ((tr.id, tr.p.clone()), tr.clone())).collect(),
            vstyle: frame.vstyle.iter().cloned().collect(),
            fonts: frame.fonts.clone(),
            webfonts: frame.webfonts.clone(),
            sheets,
            adopted_sheets: frame.adopted_sheets.clone(),
            root_id,
            nodes,
            inputs,
            top_layer: frame.top_layer.clone(),
            cursor: None,
            canvas_assets: BTreeMap::new(),
            logs: Vec::new(),
            net: Vec::new(),
        }
    }

    /// The frame of `#f` node `id`, at any depth.
    fn frame_mut(&mut self, id: u32) -> Option<&mut FrameSnapshot> {
        if matches!(self.nodes.get(&id), Some(VNode::Frame { .. })) {
            return self.nodes.get_mut(&id).and_then(|n| match n {
                VNode::Frame { frame, .. } => Some(&mut **frame),
                _ => None,
            });
        }
        let mut todo: Vec<&mut DomNode> = self
            .nodes
            .values_mut()
            .filter_map(|n| match n {
                VNode::Frame { frame, .. } => Some(&mut frame.tree),
                _ => None,
            })
            .collect();
        while let Some(n) = todo.pop() {
            match n {
                DomNode::Frame { id: i, frame } => {
                    if *i == id {
                        return Some(&mut **frame);
                    }
                    todo.push(&mut frame.tree);
                }
                DomNode::Element { children, .. } | DomNode::ShadowRoot { children, .. } => todo.extend(children),
                _ => {}
            }
        }
        None
    }

    /// Applies a single timeline event to this virtual DOM state.
    pub fn apply_event(&mut self, event: &DcastEvent) {
        match &event.payload {
            EventPayload::Kf(kf) => {
                let logs = std::mem::take(&mut self.logs);
                let net = std::mem::take(&mut self.net);
                let mut cursor = self.cursor.take();
                // A new document (navigation) has none of the old one's hover or focus.
                if let Some(c) = cursor.as_mut().filter(|_| kf.epoch != self.epoch) {
                    c.hover.clear();
                    c.focus = None;
                }
                *self = VirtualDom::from_frame(kf.epoch, &kf.frame);
                self.logs = logs;
                self.net = net;
                self.cursor = cursor;
            }
            EventPayload::Mut(m) => {
                if m.epoch != self.epoch {
                    return;
                }
                let mut re_added = BTreeSet::new();
                for add in &m.add {
                    collect_dom_node_ids(&add.n, &mut re_added);
                }
                for &rem_id in &m.rem {
                    self.detach_node(rem_id);
                    if !re_added.contains(&rem_id) {
                        self.remove_subtree(rem_id);
                    }
                }
                for add in &m.add {
                    let node_id = add.n.id();
                    let mut ids = BTreeSet::new();
                    collect_dom_node_ids(&add.n, &mut ids);
                    // Nothing lands deeper than the format's limit (SCHEMA.md §1), and a node is
                    // never placed under itself: the tree walks after this stay bounded.
                    let base = self.depth_of(add.p);
                    if base >= MAX_DOM_DEPTH || ids.contains(&add.p) {
                        continue;
                    }
                    let mut clipped = None;
                    if base + tree_height(&add.n) > MAX_DOM_DEPTH {
                        let mut n = add.n.clone();
                        clip_tree(&mut n, base + 1, &mut |_, _| {});
                        ids.clear();
                        collect_dom_node_ids(&n, &mut ids);
                        clipped = Some(n);
                    }
                    let n = clipped.as_ref().unwrap_or(&add.n);
                    // An add of an existing node id is a move, never a duplicate: every node of
                    // the added subtree that is live elsewhere leaves its old place first.
                    for id in ids {
                        if self.nodes.contains_key(&id) {
                            self.detach_node(id);
                        }
                    }
                    insert_dom_node(&mut self.nodes, n, Some(add.p));
                    if let Some(parent_node) = self.nodes.get_mut(&add.p)
                        && let Some(children) = parent_node.children_mut()
                    {
                        children.retain(|&c| c != node_id);
                        match add.prev {
                            None => children.insert(0, node_id),
                            Some(prev_id) => {
                                if let Some(pos) = children.iter().position(|&c| c == prev_id) {
                                    children.insert(pos + 1, node_id);
                                } else {
                                    children.push(node_id);
                                }
                            }
                        }
                    }
                }
                for (id, text) in &m.txt {
                    if let Some(VNode::Text { text: t, .. } | VNode::Comment { text: t, .. }) =
                        self.nodes.get_mut(id)
                    {
                        *t = text.clone();
                    }
                }
                for (id, name, val) in &m.attr {
                    if let Some(VNode::Element { attrs, .. }) = self.nodes.get_mut(id) {
                        match val {
                            Some(v) => {
                                attrs.insert(name.clone(), v.clone());
                            }
                            None => {
                                attrs.remove(name);
                            }
                        }
                    }
                }
                if let Some(top) = &m.top {
                    self.top_layer = top.clone();
                }
                for (id, css) in &m.vstyle {
                    self.vstyle.insert(*id, css.clone());
                }
                if m.fonts.is_some() {
                    self.fonts = m.fonts.clone();
                }
                for (id, fonts) in &m.frame_fonts {
                    if let Some(f) = self.frame_mut(*id) {
                        f.fonts = Some(fonts.clone());
                    }
                }
                if let Some(w) = &m.webfonts {
                    self.webfonts = w.clone();
                }
                for tr in &m.tr {
                    self.trans.insert((tr.id, tr.p.clone()), tr.clone());
                }
                for (id, name, a) in &m.anim {
                    match a {
                        Some(tr) => self.anims.insert((*id, name.clone()), *tr),
                        None => self.anims.remove(&(*id, name.clone())),
                    };
                }
                for (id, size) in &m.size {
                    match size {
                        Some(wh) => self.sizes.insert(*id, *wh),
                        None => self.sizes.remove(id),
                    };
                }
            }
            EventPayload::Css(c) => {
                if c.epoch != self.epoch {
                    return;
                }
                match c.op {
                    CssOp::Add => {
                        if let Some(id) = c.sheet_id {
                            self.sheets.insert(
                                id,
                                StyleSheetRecord {
                                    id,
                                    css: c.css.clone().unwrap_or_default(),
                                    media: None,
                                    disabled: None,
                                    adopted: Some(c.owner_id.is_some()),
                                    extra: Default::default(),
                                },
                            );
                        }
                    }
                    CssOp::Replace => {
                        if let Some(id) = c.sheet_id {
                            let css = c.css.clone().unwrap_or_default();
                            self.sheets
                                .entry(id)
                                .and_modify(|s| s.css = css.clone())
                                .or_insert_with(|| StyleSheetRecord {
                                    id,
                                    css,
                                    media: None,
                                    disabled: None,
                                    adopted: None,
                                    extra: Default::default(),
                                });
                        }
                    }
                    CssOp::Insert => {
                        if let (Some(id), Some(rule)) = (c.sheet_id, &c.rule) {
                            let sheet = self.sheets.entry(id).or_insert_with(|| StyleSheetRecord {
                                id,
                                css: String::new(),
                                media: None,
                                disabled: None,
                                adopted: None,
                                extra: Default::default(),
                            });
                            if !sheet.css.is_empty() {
                                sheet.css.push('\n');
                            }
                            sheet.css.push_str(rule);
                        }
                    }
                    CssOp::Delete => {
                        if let Some(id) = c.sheet_id {
                            if let Some(idx) = c.idx
                                && let Some(sheet) = self.sheets.get_mut(&id)
                            {
                                let mut rules: Vec<&str> = sheet.css.lines().collect();
                                if idx < rules.len() {
                                    rules.remove(idx);
                                    sheet.css = rules.join("\n");
                                }
                            } else {
                                self.sheets.remove(&id);
                            }
                        }
                    }
                    CssOp::Adopted => {
                        let ids = c.sheet_ids.clone().unwrap_or_default();
                        match c.owner_id {
                            None | Some(0) => {
                                self.adopted_sheets = ids;
                            }
                            Some(owner_id) => {
                                if let Some(VNode::ShadowRoot { sheets, .. }) =
                                    self.nodes.get_mut(&owner_id)
                                {
                                    *sheets = ids;
                                }
                            }
                        }
                    }
                }
            }
            EventPayload::Inp(inp) => {
                if inp.epoch != self.epoch {
                    return;
                }
                let entry = self.inputs.entry(inp.id).or_insert_with(|| InputState {
                    id: inp.id,
                    val: None,
                    chk: None,
                    sel: None,
                    extra: Default::default(),
                });
                if inp.val.is_some() {
                    entry.val = inp.val.clone();
                }
                if inp.chk.is_some() {
                    entry.chk = inp.chk;
                }
                if inp.sel.is_some() {
                    entry.sel = inp.sel;
                }
            }
            EventPayload::Scr(scr) => {
                if scr.epoch != self.epoch {
                    return;
                }
                self.scroll_map.insert(scr.id, (scr.x, scr.y));
                if scr.id == 0 {
                    self.scroll = [scr.x, scr.y];
                }
            }
            EventPayload::Ptr(ptr) => {
                if ptr.epoch != self.epoch {
                    return;
                }
                let prev_down = self.cursor.as_ref().map(|c| c.down).unwrap_or(false);
                let prev_hover = self
                    .cursor
                    .as_ref()
                    .map(|c| c.hover.clone())
                    .unwrap_or_default();
                let prev_focus = self.cursor.as_ref().and_then(|c| c.focus);
                let down = match ptr.k {
                    PtrKind::Down => true,
                    PtrKind::Up | PtrKind::Click => false,
                    PtrKind::Move => prev_down,
                };
                self.cursor = Some(CursorState {
                    x: ptr.x,
                    y: ptr.y,
                    down,
                    target_id: ptr.id,
                    sel: ptr.sel.clone(),
                    label: ptr.label.clone(),
                    hover: ptr.hover.clone().unwrap_or(prev_hover),
                    // `focus: 0` = the document: nothing focused (a blur).
                    focus: ptr.focus.or(prev_focus).filter(|f| *f != 0),
                });
            }
            EventPayload::Sel(_) => {}
            EventPayload::Vp(vp) => {
                self.vp = Viewport {
                    w: vp.w,
                    h: vp.h,
                    dpr: vp.dpr,
                    extra: Default::default(),
                };
            }
            EventPayload::Can(can) => {
                if can.epoch != self.epoch {
                    return;
                }
                self.canvas_assets
                    .insert(can.id, (can.asset.clone(), can.w, can.h));
            }
            // Pixel tiles and media playback state do not change the DOM.
            EventPayload::Tile(_) | EventPayload::Media(_) | EventPayload::Aud(_) => {}
            EventPayload::Nav(nav) => {
                self.url = nav.url.clone();
                self.title = nav.title.clone();
                if nav.kind == NavKind::Load {
                    self.epoch = nav.epoch;
                }
            }
            EventPayload::Log(log) => {
                self.logs.push((event.t, log.clone()));
            }
            EventPayload::Net(net) => {
                self.net.push((event.t, net.clone()));
            }
            // A newer writer's event says nothing this state knows of.
            EventPayload::Mark(_) | EventPayload::Unknown(_) => {}
        }
    }

    /// Level of `node_id` in the tree (its root is 1; 0 if absent), counted up the parent links
    /// and capped past [`MAX_DOM_DEPTH`].
    fn depth_of(&self, node_id: u32) -> usize {
        let mut depth = 0;
        let mut cur = self.nodes.get(&node_id);
        while let Some(n) = cur {
            depth += 1;
            if depth > MAX_DOM_DEPTH {
                break;
            }
            cur = n.parent().and_then(|p| self.nodes.get(&p));
        }
        depth
    }

    fn detach_node(&mut self, node_id: u32) {
        let parent_id = self.nodes.get(&node_id).and_then(|n| n.parent());
        if let Some(pid) = parent_id
            && let Some(parent_node) = self.nodes.get_mut(&pid)
            && let Some(children) = parent_node.children_mut()
        {
            children.retain(|&c| c != node_id);
        }
        if let Some(node) = self.nodes.get_mut(&node_id) {
            node.set_parent(None);
        }
    }

    fn remove_subtree(&mut self, node_id: u32) {
        let children: Vec<u32> = self
            .nodes
            .get(&node_id)
            .and_then(|n| n.children())
            .map(|c| c.to_vec())
            .unwrap_or_default();
        for c in children {
            self.remove_subtree(c);
        }
        self.nodes.remove(&node_id);
        self.inputs.remove(&node_id);
        self.sizes.remove(&node_id);
        self.anims.retain(|(id, _), _| *id != node_id);
        self.trans.retain(|(id, _), _| *id != node_id);
        self.vstyle.remove(&node_id);
    }

    /// Exports the current virtual DOM state back into a full `FrameSnapshot` (used for keyframe rebalancing).
    pub fn to_frame_snapshot(&self) -> FrameSnapshot {
        let tree = self
            .export_node(self.root_id)
            .unwrap_or_else(|| DomNode::element(self.root_id, "#doc"));
        let sheets: Vec<StyleSheetRecord> = self.sheets.values().cloned().collect();
        let inputs: Vec<InputState> = self
            .inputs
            .iter()
            .filter(|(id, _)| self.nodes.contains_key(id))
            .map(|(_, v)| v.clone())
            .collect();

        FrameSnapshot {
            url: self.url.clone(),
            title: self.title.clone(),
            vp: self.vp.clone(),
            color_scheme: Some(self.color_scheme),
            scroll: self.scroll,
            sheets,
            adopted_sheets: self.adopted_sheets.clone(),
            tree,
            inputs,
            top_layer: self.top_layer.clone(),
            scrollbar: self.scrollbar,
            scrollbars: self.scrollbars,
            opaque: Vec::new(),
            sizes: self.sizes.iter().filter(|(id, _)| self.nodes.contains_key(id)).map(|(id, (w, h))| (*id, *w, *h)).collect(),
            anims: self.anims.iter().filter(|((id, _), _)| self.nodes.contains_key(id)).map(|((id, n), (t, r))| (*id, n.clone(), *t, *r)).collect(),
            trans: self.trans.iter().filter(|((id, _), _)| self.nodes.contains_key(id)).map(|(_, tr)| tr.clone()).collect(),
            vstyle: self.vstyle.iter().filter(|(id, _)| self.nodes.contains_key(id)).map(|(id, c)| (*id, c.clone())).collect(),
            fonts: self.fonts.clone(),
            webfonts: self.webfonts.clone(),
            extra: Default::default(),
        }
    }

    fn export_node(&self, node_id: u32) -> Option<DomNode> {
        match self.nodes.get(&node_id)? {
            VNode::Doctype { id, name, .. } => Some(DomNode::Doctype {
                id: *id,
                name: name.clone(),
            }),
            VNode::Text { id, text, .. } => Some(DomNode::Text {
                id: *id,
                text: text.clone(),
            }),
            VNode::Comment { id, text, .. } => Some(DomNode::Comment {
                id: *id,
                text: text.clone(),
            }),
            VNode::ShadowRoot {
                id,
                mode,
                sheets,
                children,
                ..
            } => Some(DomNode::ShadowRoot {
                id: *id,
                mode: *mode,
                sheets: sheets.clone(),
                children: children.iter().filter_map(|&c| self.export_node(c)).collect(),
            }),
            VNode::Frame { id, frame, .. } => Some(DomNode::Frame {
                id: *id,
                frame: frame.clone(),
            }),
            VNode::Element {
                id,
                tag,
                attrs,
                children,
                ns,
                ..
            } => Some(DomNode::Element {
                id: *id,
                tag: tag.clone(),
                attrs: attrs.clone(),
                children: children.iter().filter_map(|&c| self.export_node(c)).collect(),
                ns: *ns,
            }),
        }
    }

    /// Collects ancestors of `node_id` (closest parent first) for selector matching.
    pub fn ancestors_of(&self, node_id: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut cur = self.nodes.get(&node_id).and_then(|n| n.parent());
        while let Some(pid) = cur {
            out.push(pid);
            cur = self.nodes.get(&pid).and_then(|n| n.parent());
        }
        out
    }

    /// Returns all node IDs matching a CSS selector list in document order.
    pub fn query_selector_all(&self, selector: &str) -> Result<Vec<u32>> {
        let list = SelectorList::parse(selector)?;
        let mut matches = Vec::new();
        let mut ancestor_stack = Vec::new();
        self.query_walk(self.root_id, &list, &mut ancestor_stack, &mut matches);
        Ok(matches)
    }

    fn query_walk(
        &self,
        node_id: u32,
        list: &SelectorList,
        ancestors: &mut Vec<u32>,
        out: &mut Vec<u32>,
    ) {
        let Some(node) = self.nodes.get(&node_id) else {
            return;
        };
        match node {
            VNode::Element {
                id,
                tag,
                attrs,
                children,
                ..
            } => {
                // Build closest-first ancestor views.
                let anc_views: Vec<ElementView<'_>> = ancestors
                    .iter()
                    .rev()
                    .filter_map(|aid| match self.nodes.get(aid) {
                        Some(VNode::Element { tag, attrs, .. }) => Some(ElementView { tag, attrs }),
                        _ => None,
                    })
                    .collect();
                if list.matches(ElementView { tag, attrs }, &anc_views) {
                    out.push(*id);
                }
                ancestors.push(*id);
                for &c in children {
                    self.query_walk(c, list, ancestors, out);
                }
                ancestors.pop();
            }
            VNode::ShadowRoot { children, .. } => {
                for &c in children {
                    self.query_walk(c, list, ancestors, out);
                }
            }
            _ => {}
        }
    }

    /// Computes concatenated visible text inside a subtree.
    pub fn text_content(&self, node_id: u32) -> String {
        let mut buf = String::new();
        self.collect_text(node_id, &mut buf);
        buf.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn collect_text(&self, node_id: u32, buf: &mut String) {
        let Some(node) = self.nodes.get(&node_id) else {
            return;
        };
        match node {
            VNode::Text { text, .. } => {
                if !buf.is_empty() && !buf.ends_with(' ') {
                    buf.push(' ');
                }
                buf.push_str(text);
            }
            VNode::Element { tag, children, .. } => {
                if matches!(tag.to_ascii_lowercase().as_str(), "style" | "script" | "head") {
                    return;
                }
                for &c in children {
                    self.collect_text(c, buf);
                }
            }
            VNode::ShadowRoot { children, .. } => {
                for &c in children {
                    self.collect_text(c, buf);
                }
            }
            _ => {}
        }
    }

    /// Serializes a subtree to compact HTML (used by `--raw-html`).
    pub fn to_html(&self, node_id: u32, max_depth: usize) -> String {
        let mut out = String::new();
        self.write_html(node_id, 0, max_depth, &mut out);
        out
    }

    fn write_html(&self, node_id: u32, depth: usize, max_depth: usize, out: &mut String) {
        let Some(node) = self.nodes.get(&node_id) else {
            return;
        };
        match node {
            VNode::Doctype { name, .. } => {
                out.push_str(&format!("<!DOCTYPE {name}>"));
            }
            VNode::Text { text, .. } => {
                out.push_str(&escape_html(text));
            }
            VNode::Comment { text, .. } => {
                out.push_str(&format!("<!--{text}-->"));
            }
            VNode::ShadowRoot { children, .. } => {
                for &c in children {
                    self.write_html(c, depth, max_depth, out);
                }
            }
            VNode::Frame { frame, .. } => {
                out.push_str(&format!("<!-- iframe: {} -->", escape_html(&frame.url)));
            }
            VNode::Element {
                tag,
                attrs,
                children,
                ..
            } => {
                if tag == "#doc" {
                    for &c in children {
                        self.write_html(c, depth, max_depth, out);
                    }
                    return;
                }
                out.push('<');
                out.push_str(tag);
                for (k, v) in attrs {
                    out.push(' ');
                    out.push_str(k);
                    out.push_str("=\"");
                    out.push_str(&escape_html_attr(v));
                    out.push('"');
                }
                if is_void_tag(tag) && children.is_empty() {
                    out.push('>');
                    return;
                }
                out.push('>');
                if depth < max_depth {
                    for &c in children {
                        self.write_html(c, depth + 1, max_depth, out);
                    }
                } else if !children.is_empty() {
                    out.push_str("...");
                }
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
        }
    }
}

fn insert_dom_node(map: &mut BTreeMap<u32, VNode>, node: &DomNode, parent: Option<u32>) {
    match node {
        DomNode::Doctype { id, name } => {
            map.insert(
                *id,
                VNode::Doctype {
                    id: *id,
                    name: name.clone(),
                    parent,
                },
            );
        }
        DomNode::Text { id, text } => {
            map.insert(
                *id,
                VNode::Text {
                    id: *id,
                    text: text.clone(),
                    parent,
                },
            );
        }
        DomNode::Comment { id, text } => {
            map.insert(
                *id,
                VNode::Comment {
                    id: *id,
                    text: text.clone(),
                    parent,
                },
            );
        }
        DomNode::ShadowRoot {
            id,
            mode,
            sheets,
            children,
        } => {
            let child_ids: Vec<u32> = children.iter().map(|c| c.id()).collect();
            map.insert(
                *id,
                VNode::ShadowRoot {
                    id: *id,
                    mode: *mode,
                    sheets: sheets.clone(),
                    children: child_ids,
                    parent,
                },
            );
            for c in children {
                insert_dom_node(map, c, Some(*id));
            }
        }
        DomNode::Frame { id, frame } => {
            map.insert(
                *id,
                VNode::Frame {
                    id: *id,
                    frame: frame.clone(),
                    parent,
                },
            );
        }
        DomNode::Element {
            id,
            tag,
            attrs,
            children,
            ns,
        } => {
            let child_ids: Vec<u32> = children.iter().map(|c| c.id()).collect();
            map.insert(
                *id,
                VNode::Element {
                    id: *id,
                    tag: tag.clone(),
                    attrs: attrs.clone(),
                    children: child_ids,
                    ns: *ns,
                    parent,
                },
            );
            for c in children {
                insert_dom_node(map, c, Some(*id));
            }
        }
    }
}

fn collect_dom_node_ids(node: &DomNode, out: &mut BTreeSet<u32>) {
    out.insert(node.id());
    if let Some(children) = node.children() {
        for c in children {
            collect_dom_node_ids(c, out);
        }
    }
}

/// Reconstructs the virtual DOM at exact timestamp `t_ms` by finding the nearest prior `"kf"`
/// keyframe and replaying events up to `t_ms`.
pub fn reconstruct_at(doc: &DcastDocument, t_ms: u64) -> Result<VirtualDom> {
    // Find the last keyframe with event.t <= t_ms.
    let kf_idx = doc
        .events
        .iter()
        .rposition(|e| e.t <= t_ms && matches!(e.payload, EventPayload::Kf(_)));
    let Some(start_idx) = kf_idx else {
        return Err(DcastError::NoKeyframe { t_ms });
    };

    let EventPayload::Kf(kf) = &doc.events[start_idx].payload else {
        return Err(DcastError::NoKeyframe { t_ms });
    };

    let mut dom = VirtualDom::from_frame(kf.epoch, &kf.frame);
    // Preserve trace events prior to start_idx for complete inspection context, and the pointer
    // state of this document (hover, focus) as playback has it at the keyframe.
    for ev in &doc.events[..start_idx] {
        if matches!(&ev.payload, EventPayload::Log(_) | EventPayload::Net(_))
            || matches!(&ev.payload, EventPayload::Ptr(p) if p.epoch == kf.epoch)
        {
            dom.apply_event(ev);
        }
    }
    for ev in &doc.events[start_idx + 1..] {
        if ev.t > t_ms {
            break;
        }
        dom.apply_event(ev);
    }
    Ok(dom)
}

// ---------------------------------------------------------------------------
// inspect_summary
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClickSummary {
    pub t_ms: u64,
    pub node_id: Option<u32>,
    pub selector: Option<String>,
    pub label: Option<String>,
    pub x: f64,
    pub y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loc: Option<Locator>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsoleErrorSummary {
    pub t_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FailedNetSummary {
    pub t_ms: u64,
    pub method: String,
    pub url: String,
    pub status: u16,
    pub dur_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SizeStats {
    pub events: usize,
    pub keyframes: usize,
    pub assets: usize,
    pub total_asset_bytes: u64,
    pub audio_tracks: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineSummary {
    pub title: String,
    pub url: String,
    pub generator: String,
    pub duration_ms: u64,
    pub viewport: Viewport,
    pub color_scheme: ColorScheme,
    pub pages: Vec<PageEntry>,
    pub clicks: Vec<ClickSummary>,
    pub console_errors: Vec<ConsoleErrorSummary>,
    pub failed_network: Vec<FailedNetSummary>,
    pub markers: Vec<MarkerEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<Annotation>,
    /// Times that contradict each other ([`crate::retime::verify_times`]); empty in a sound file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub time_errors: Vec<InvariantViolation>,
    pub stats: SizeStats,
}

/// Projects a summary onto the comma-separated field groups of `inspect --fields`
/// (`meta`, `errors`, `network`, or any top-level summary key).
pub fn filter_summary_fields(summary: &TimelineSummary, fields: &str) -> serde_json::Value {
    let full = serde_json::to_value(summary).unwrap_or(serde_json::Value::Null);
    let mut filtered = serde_json::Map::new();
    for field in fields.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let keys = match field {
            "meta" => vec!["title", "url", "generator", "duration_ms", "viewport", "color_scheme"],
            "errors" => vec!["console_errors", "time_errors"],
            "network" => vec!["failed_network"],
            other => vec![other],
        };
        for k in keys {
            if let Some(v) = full.get(k) {
                filtered.insert(k.to_string(), v.clone());
            }
        }
    }
    serde_json::Value::Object(filtered)
}

/// Produces a compact (~400-token) structured summary of a recording.
pub fn inspect_summary(doc: &DcastDocument) -> TimelineSummary {
    let mut clicks = Vec::new();
    let mut console_errors = Vec::new();
    let mut failed_network = Vec::new();
    // Markers come only from the `mark` events (the one source of truth).
    let markers = doc.markers();
    let mut keyframes = 0usize;

    for ev in &doc.events {
        match &ev.payload {
            EventPayload::Kf(_) => keyframes += 1,
            EventPayload::Ptr(ptr) if ptr.k == PtrKind::Click => {
                clicks.push(ClickSummary {
                    t_ms: ev.t,
                    node_id: ptr.id,
                    selector: ptr.sel.clone(),
                    label: ptr.label.clone(),
                    x: ptr.x,
                    y: ptr.y,
                    loc: ptr.loc.clone(),
                });
            }
            EventPayload::Log(log) if log.lvl == LogLevel::Error => {
                console_errors.push(ConsoleErrorSummary {
                    t_ms: ev.t,
                    text: log.text.clone(),
                });
            }
            EventPayload::Net(net) if net.status >= 400 || net.status == 0 => {
                failed_network.push(FailedNetSummary {
                    t_ms: ev.t,
                    method: net.method.clone(),
                    url: net.url.clone(),
                    status: net.status,
                    dur_ms: net.dur_ms,
                });
            }
            _ => {}
        }
    }

    let total_asset_bytes: u64 = doc.assets.values().map(|a| a.len).sum();
    TimelineSummary {
        title: doc.meta.title.clone(),
        url: doc.meta.url.clone(),
        generator: doc.meta.generator.clone(),
        duration_ms: doc.computed_duration_ms(),
        viewport: doc.meta.viewport.clone(),
        color_scheme: doc.meta.color_scheme,
        pages: doc.meta.pages.clone(),
        clicks,
        console_errors,
        failed_network,
        markers,
        annotations: doc.annotations.clone(),
        time_errors: crate::retime::verify_times(doc),
        stats: SizeStats {
            events: doc.events.len(),
            keyframes,
            assets: doc.assets.len(),
            total_asset_bytes,
            audio_tracks: doc.audio.len(),
        },
    }
}

pub fn format_summary(s: &TimelineSummary) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{} ({})\n  duration: {:.2}s | viewport: {}x{}@{}x ({}) | events: {} (kf: {}) | assets: {} ({} B)\n",
        s.title,
        s.url,
        s.duration_ms as f64 / 1000.0,
        s.viewport.w,
        s.viewport.h,
        s.viewport.dpr,
        match s.color_scheme {
            ColorScheme::Light => "light",
            ColorScheme::Dark => "dark",
        },
        s.stats.events,
        s.stats.keyframes,
        s.stats.assets,
        s.stats.total_asset_bytes,
    ));
    if !s.pages.is_empty() {
        out.push_str("Pages:\n");
        for p in &s.pages {
            out.push_str(&format!("  @{:.2}s {} ({})\n", p.t as f64 / 1000.0, p.url, p.title));
        }
    }
    if !s.clicks.is_empty() {
        out.push_str("Clicks:\n");
        for c in &s.clicks {
            let role_name = c.loc.as_ref().map(|l| format!("{} ", l.role)).unwrap_or_default();
            let lbl = c
                .loc
                .as_ref()
                .map(|l| l.name.as_str())
                .filter(|n| !n.is_empty())
                .or(c.label.as_deref())
                .unwrap_or("");
            let sel = c.selector.as_deref().unwrap_or("");
            let node = c
                .node_id
                .map(|id| format!("n{id}"))
                .unwrap_or_else(|| "?".into());
            out.push_str(&format!(
                "  @{:.2}s [{node}] {role_name}{sel} \"{lbl}\" ({:.0},{:.0})\n",
                c.t_ms as f64 / 1000.0,
                c.x,
                c.y
            ));
        }
    }
    if !s.markers.is_empty() {
        out.push_str("Markers:\n");
        for m in &s.markers {
            let lbl = m.label.as_deref().unwrap_or("");
            out.push_str(&format!(
                "  @{:.2}s {} {}\n",
                m.t as f64 / 1000.0,
                m.name,
                lbl
            ));
        }
    }
    if !s.annotations.is_empty() {
        out.push_str("Annotations:\n");
        for a in &s.annotations {
            let dur = a.dur.map(|d| format!("+{:.2}s", d as f64 / 1000.0)).unwrap_or_default();
            let target = a
                .target
                .as_ref()
                .map(|t| match (t.id, &t.sel) {
                    (Some(id), _) => format!(" [n{id}]"),
                    (None, Some(sel)) => format!(" [{sel}]"),
                    (None, None) => String::new(),
                })
                .unwrap_or_default();
            out.push_str(&format!(
                "  @{:.2}s{dur} {} {}{target} \"{}\"\n",
                a.t as f64 / 1000.0,
                a.id,
                a.kind,
                a.text
            ));
        }
    }
    if !s.time_errors.is_empty() {
        out.push_str("Time errors (`domcast verify` fails):\n");
        for v in &s.time_errors {
            out.push_str(&format!("  [{}] {}\n", v.code, v.message));
        }
    }
    if !s.console_errors.is_empty() {
        out.push_str("Console errors:\n");
        for e in &s.console_errors {
            out.push_str(&format!("  @{:.2}s {}\n", e.t_ms as f64 / 1000.0, e.text));
        }
    }
    if !s.failed_network.is_empty() {
        out.push_str("Failed network:\n");
        for n in &s.failed_network {
            out.push_str(&format!(
                "  @{:.2}s {} {} -> {} ({}ms)\n",
                n.t_ms as f64 / 1000.0,
                n.method,
                n.url,
                n.status,
                n.dur_ms
            ));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// inspect_at
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct InspectAtOpts {
    pub selector: Option<String>,
    pub around: Option<u32>,
    pub depth: usize,
    pub raw_html: bool,
    pub max_chars: usize,
}

impl Default for InspectAtOpts {
    fn default() -> Self {
        Self {
            selector: None,
            around: None,
            depth: 6,
            raw_html: false,
            max_chars: 8000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectAtResult {
    pub t_ms: u64,
    pub url: String,
    pub title: String,
    pub viewport: Viewport,
    pub content: String,
    pub truncated: bool,
}

impl InspectAtResult {
    /// True when the rendered tree or HTML contains at least one node.
    pub fn has_nodes(&self) -> bool {
        self.content.contains("- ") || self.content.contains('<')
    }
}

/// Inspects the reconstructed DOM at `t_ms` as a compact Playwright-style semantic tree or raw HTML.
pub fn inspect_at(
    doc: &DcastDocument,
    t_ms: u64,
    opts: &InspectAtOpts,
) -> Result<InspectAtResult> {
    let dom = reconstruct_at(doc, t_ms)?;
    let roots: Vec<u32> = if let Some(sel) = &opts.selector {
        dom.query_selector_all(sel)?
    } else if let Some(node_id) = opts.around {
        // Walk up 2 ancestor levels for context when possible.
        let mut target = node_id;
        for _ in 0..2 {
            if let Some(p) = dom.nodes.get(&target).and_then(|n| n.parent()) {
                if let Some(VNode::Element { tag, .. }) = dom.nodes.get(&p)
                    && tag != "#doc"
                    && tag != "html"
                {
                    target = p;
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        if dom.nodes.contains_key(&target) {
            vec![target]
        } else {
            vec![]
        }
    } else {
        vec![dom.root_id]
    };

    let mut content = String::new();
    if opts.raw_html {
        for r in &roots {
            if !content.is_empty() {
                content.push('\n');
            }
            content.push_str(&dom.to_html(*r, opts.depth));
        }
    } else {
        content.push_str(&format!(
            "@{:.2}s {} ({}x{})\n",
            t_ms as f64 / 1000.0,
            dom.url,
            dom.vp.w,
            dom.vp.h
        ));
        let force_show = opts.selector.is_some() || opts.around.is_some();
        for (i, &r) in roots.iter().enumerate() {
            render_semantic_node(&dom, r, 0, opts.depth, force_show && i < roots.len(), &mut content);
        }
    }

    let truncated = content.chars().count() > opts.max_chars;
    if truncated {
        content = content.chars().take(opts.max_chars).collect::<String>();
        content.push_str("\n... [truncated]");
    }

    Ok(InspectAtResult {
        t_ms,
        url: dom.url,
        title: dom.title,
        viewport: dom.vp,
        content,
        truncated,
    })
}

fn render_semantic_node(
    dom: &VirtualDom,
    node_id: u32,
    depth: usize,
    max_depth: usize,
    force_show: bool,
    out: &mut String,
) {
    if depth > max_depth {
        return;
    }
    let Some(node) = dom.nodes.get(&node_id) else {
        return;
    };
    match node {
        VNode::Doctype { .. } | VNode::Comment { .. } => {}
        VNode::Text { text, .. } => {
            let trimmed = text.trim();
            if !trimmed.is_empty() && force_show {
                let indent = "  ".repeat(depth);
                out.push_str(&format!("{indent}- text \"{}\"\n", truncate_inline(trimmed, 80)));
            }
        }
        VNode::ShadowRoot { children, .. } => {
            for &c in children {
                render_semantic_node(dom, c, depth, max_depth, false, out);
            }
        }
        VNode::Frame { id, frame, .. } => {
            let indent = "  ".repeat(depth);
            out.push_str(&format!("{indent}- iframe \"{}\" [node=n{id}]\n", frame.url));
        }
        VNode::Element {
            id,
            tag,
            attrs,
            children,
            ..
        } => {
            let lower = tag.to_ascii_lowercase();
            if matches!(lower.as_str(), "head" | "style" | "script" | "meta" | "link" | "noscript") {
                return;
            }
            if lower == "#doc" || lower == "html" || lower == "body" {
                for &c in children {
                    render_semantic_node(dom, c, depth, max_depth, false, out);
                }
                return;
            }

            let role = semantic_role(&lower, attrs);
            let is_container = role.is_none() && !force_show;
            if is_container {
                // Check if this element has direct non-whitespace text children.
                let has_direct_text = children.iter().any(|cid| {
                    matches!(dom.nodes.get(cid), Some(VNode::Text { text, .. }) if !text.trim().is_empty())
                });
                if has_direct_text && depth <= max_depth {
                    let direct: String = children
                        .iter()
                        .filter_map(|cid| match dom.nodes.get(cid) {
                            Some(VNode::Text { text, .. }) => {
                                let t = text.trim();
                                if t.is_empty() { None } else { Some(t) }
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    let indent = "  ".repeat(depth);
                    out.push_str(&format!(
                        "{indent}- text \"{}\" [node=n{id}]\n",
                        truncate_inline(&direct, 80)
                    ));
                }
                for &c in children {
                    if !matches!(dom.nodes.get(&c), Some(VNode::Text { .. })) {
                        render_semantic_node(dom, c, depth, max_depth, false, out);
                    }
                }
                return;
            }

            let role_label = role.unwrap_or(lower.as_str());
            let name = accessible_name(dom, *id, &lower, attrs);
            let indent = "  ".repeat(depth);
            out.push_str(&format!("{indent}- {role_label}"));
            if !name.is_empty() {
                out.push_str(&format!(" \"{}\"", truncate_inline(&name, 80)));
            }
            if let Some(inp) = dom.inputs.get(id) {
                if let Some(val) = &inp.val {
                    out.push_str(&format!(" value=\"{}\"", truncate_inline(val, 60)));
                }
                if let Some(chk) = inp.chk {
                    out.push_str(&format!(" checked={chk}"));
                }
                if let Some(sel) = inp.sel {
                    out.push_str(&format!(" selectedIndex={sel}"));
                }
            } else if matches!(lower.as_str(), "input" | "textarea")
                && let Some(val) = attrs.get("value")
            {
                out.push_str(&format!(" value=\"{}\"", truncate_inline(val, 60)));
            }
            out.push_str(&format!(" [node=n{id}]\n"));

            // For leaf label roles (button, link, heading, paragraph), don't duplicate text children.
            let is_leaf_label = matches!(
                role_label,
                "button" | "link" | "heading" | "paragraph" | "textbox" | "searchbox" | "img"
            );
            if !is_leaf_label || force_show {
                for &c in children {
                    if is_leaf_label && matches!(dom.nodes.get(&c), Some(VNode::Text { .. })) {
                        continue;
                    }
                    render_semantic_node(dom, c, depth + 1, max_depth, false, out);
                }
            }
        }
    }
}

pub(crate) fn semantic_role<'a>(lower_tag: &str, attrs: &'a BTreeMap<String, String>) -> Option<&'a str> {
    if let Some(r) = attrs.get("role")
        && !r.trim().is_empty()
    {
        return Some(r.trim());
    }
    match lower_tag {
        "a" => Some("link"),
        "button" => Some("button"),
        "input" => match attrs.get("type").map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("checkbox") => Some("checkbox"),
            Some("radio") => Some("radio"),
            Some("submit") | Some("button") | Some("reset") => Some("button"),
            Some("search") => Some("searchbox"),
            Some("hidden") => None,
            _ => Some("textbox"),
        },
        "textarea" => Some("textbox"),
        "select" => Some("combobox"),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Some("heading"),
        "img" => Some("img"),
        "nav" => Some("navigation"),
        "main" => Some("main"),
        "header" => Some("banner"),
        "footer" => Some("contentinfo"),
        "form" => Some("form"),
        "dialog" => Some("dialog"),
        "ul" | "ol" => Some("list"),
        "li" => Some("listitem"),
        "table" => Some("table"),
        "tr" => Some("row"),
        "th" => Some("columnheader"),
        "td" => Some("cell"),
        "p" => Some("paragraph"),
        "canvas" => Some("canvas"),
        "video" => Some("video"),
        _ => None,
    }
}

fn accessible_name(
    dom: &VirtualDom,
    node_id: u32,
    lower_tag: &str,
    attrs: &BTreeMap<String, String>,
) -> String {
    for k in ["aria-label", "alt", "placeholder", "title"] {
        if let Some(v) = attrs.get(k)
            && !v.trim().is_empty()
        {
            return v.trim().to_string();
        }
    }
    if lower_tag == "input" {
        if let Some(v) = attrs.get("name") {
            return v.clone();
        }
        return String::new();
    }
    dom.text_content(node_id)
}

fn truncate_inline(s: &str, max_chars: usize) -> String {
    let clean = s.replace('\n', " ").replace('\r', "");
    if clean.chars().count() <= max_chars {
        clean
    } else {
        let mut t: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

// ---------------------------------------------------------------------------
// inspect_diff
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputDiff {
    pub node_id: u32,
    pub before: Option<InputState>,
    pub after: Option<InputState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineDiff {
    pub t1_ms: u64,
    pub t2_ms: u64,
    pub url_before: String,
    pub url_after: String,
    pub title_before: String,
    pub title_after: String,
    pub dom_removed: Vec<String>,
    pub dom_added: Vec<String>,
    pub input_changes: Vec<InputDiff>,
    pub network_calls: Vec<FailedNetSummary>,
}

/// Computes semantic DOM + input + URL + network diff between `t1_ms` and `t2_ms`.
pub fn inspect_diff(doc: &DcastDocument, t1_ms: u64, t2_ms: u64) -> Result<TimelineDiff> {
    let (lo, hi) = if t1_ms <= t2_ms {
        (t1_ms, t2_ms)
    } else {
        (t2_ms, t1_ms)
    };
    let d1 = reconstruct_at(doc, lo)?;
    let d2 = reconstruct_at(doc, hi)?;

    let opts = InspectAtOpts {
        depth: 8,
        max_chars: 100_000,
        ..Default::default()
    };
    let s1 = inspect_at(doc, lo, &opts)?;
    let s2 = inspect_at(doc, hi, &opts)?;

    // Skip the first header line (`@t url (vp)`) when diffing semantic lines.
    let lines1: Vec<&str> = s1.content.lines().skip(1).collect();
    let lines2: Vec<&str> = s2.content.lines().skip(1).collect();
    let set1: BTreeSet<&str> = lines1.iter().copied().collect();
    let set2: BTreeSet<&str> = lines2.iter().copied().collect();

    let dom_removed: Vec<String> = lines1
        .into_iter()
        .filter(|l| !set2.contains(l))
        .map(|s| s.to_string())
        .collect();
    let dom_added: Vec<String> = lines2
        .into_iter()
        .filter(|l| !set1.contains(l))
        .map(|s| s.to_string())
        .collect();

    let mut all_input_ids: BTreeSet<u32> = d1.inputs.keys().copied().collect();
    all_input_ids.extend(d2.inputs.keys().copied());
    let mut input_changes = Vec::new();
    for id in all_input_ids {
        let before = d1.inputs.get(&id).cloned();
        let after = d2.inputs.get(&id).cloned();
        if before != after {
            input_changes.push(InputDiff {
                node_id: id,
                before,
                after,
            });
        }
    }

    let mut network_calls = Vec::new();
    for ev in &doc.events {
        if ev.t > lo
            && ev.t <= hi
            && let EventPayload::Net(net) = &ev.payload
        {
            network_calls.push(FailedNetSummary {
                t_ms: ev.t,
                method: net.method.clone(),
                url: net.url.clone(),
                status: net.status,
                dur_ms: net.dur_ms,
            });
        }
    }

    Ok(TimelineDiff {
        t1_ms: lo,
        t2_ms: hi,
        url_before: d1.url,
        url_after: d2.url,
        title_before: d1.title,
        title_after: d2.title,
        dom_removed,
        dom_added,
        input_changes,
        network_calls,
    })
}

/// Human-readable input state: `"text"`, `checked` / `unchecked`, `option #2`, or `(none)`.
fn input_text(i: Option<&InputState>) -> String {
    let Some(i) = i else { return "(none)".into() };
    let mut parts = Vec::new();
    if let Some(v) = &i.val {
        parts.push(format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")));
    }
    if let Some(c) = i.chk {
        parts.push(if c { "checked".into() } else { "unchecked".into() });
    }
    if let Some(s) = i.sel {
        parts.push(format!("option #{s}"));
    }
    if parts.is_empty() { "(empty)".into() } else { parts.join(" ") }
}

pub fn format_diff(d: &TimelineDiff) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "diff {:.2}s -> {:.2}s\n",
        d.t1_ms as f64 / 1000.0,
        d.t2_ms as f64 / 1000.0
    ));
    if d.url_before != d.url_after {
        out.push_str(&format!("url: {} -> {}\n", d.url_before, d.url_after));
    }
    if d.title_before != d.title_after {
        out.push_str(&format!("title: {} -> {}\n", d.title_before, d.title_after));
    }
    for l in &d.dom_removed {
        out.push_str(&format!("- {l}\n"));
    }
    for l in &d.dom_added {
        out.push_str(&format!("+ {l}\n"));
    }
    for ic in &d.input_changes {
        out.push_str(&format!(
            "input [n{}]: {} -> {}\n",
            ic.node_id,
            input_text(ic.before.as_ref()),
            input_text(ic.after.as_ref())
        ));
    }
    for n in &d.network_calls {
        out.push_str(&format!(
            "net @{:.2}s {} {} -> {} ({}ms)\n",
            n.t_ms as f64 / 1000.0,
            n.method,
            n.url,
            n.status,
            n.dur_ms
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// search_timeline
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub t_ms: u64,
    pub node_id: u32,
    pub snippet: String,
}

/// Searches across all keyframes, text/node/attr mutations, and input updates in the timeline.
static BASE64_DATA_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(?i)(data:[^,\s"')]*;base64,)[A-Za-z0-9+/=]+"#).unwrap());

/// `text` with the base64 payload of every `data:` URL removed (binary bytes are never search
/// content; the `data:<mime>;base64,` prefix stays).
fn without_base64_payloads(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains(";base64,") {
        return std::borrow::Cow::Borrowed(text);
    }
    BASE64_DATA_RE.replace_all(text, "$1")
}

pub fn search_timeline(doc: &DcastDocument, query: &str) -> Vec<SearchHit> {
    let q = query.to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    let mut seen: BTreeSet<(u32, String)> = BTreeSet::new();

    let mut push_hit = |t_ms: u64, node_id: u32, text: &str| {
        // Text only: base64 payloads of `data:` URLs (inline fonts, images) are bytes.
        let text = &*without_base64_payloads(text);
        if text.to_lowercase().contains(&q) {
            let snippet = make_snippet(text, &q, 100);
            if seen.insert((node_id, snippet.clone())) {
                hits.push(SearchHit {
                    t_ms,
                    node_id,
                    snippet,
                });
            }
        }
    };

    for ev in &doc.events {
        match &ev.payload {
            EventPayload::Kf(kf) => {
                search_dom_node(ev.t, &kf.frame.tree, &mut push_hit);
                for inp in &kf.frame.inputs {
                    if let Some(v) = &inp.val {
                        push_hit(ev.t, inp.id, v);
                    }
                }
            }
            EventPayload::Mut(m) => {
                for add in &m.add {
                    search_dom_node(ev.t, &add.n, &mut push_hit);
                }
                for (id, text) in &m.txt {
                    push_hit(ev.t, *id, text);
                }
                for (id, _name, val) in &m.attr {
                    if let Some(v) = val {
                        push_hit(ev.t, *id, v);
                    }
                }
            }
            EventPayload::Inp(inp) => {
                if let Some(v) = &inp.val {
                    push_hit(ev.t, inp.id, v);
                }
            }
            _ => {}
        }
    }

    hits
}

fn search_dom_node(t_ms: u64, node: &DomNode, push: &mut impl FnMut(u64, u32, &str)) {
    match node {
        DomNode::Text { id, text } => push(t_ms, *id, text),
        DomNode::Element {
            id,
            attrs,
            children,
            ..
        } => {
            for v in attrs.values() {
                push(t_ms, *id, v);
            }
            for c in children {
                search_dom_node(t_ms, c, push);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                search_dom_node(t_ms, c, push);
            }
        }
        DomNode::Frame { frame, .. } => {
            search_dom_node(t_ms, &frame.tree, push);
        }
        DomNode::Doctype { .. } | DomNode::Comment { .. } => {}
    }
}

fn make_snippet(text: &str, lower_query: &str, max_len: usize) -> String {
    let lower = text.to_lowercase();
    let Some(byte_pos) = lower.find(lower_query) else {
        return truncate_inline(text, max_len);
    };
    let match_char = lower[..byte_pos].chars().count();
    let total_chars = text.chars().count();
    let half = max_len / 2;
    let start = match_char.saturating_sub(half);
    let end = (start + max_len).min(total_chars);
    let slice: String = text.chars().skip(start).take(end - start).collect();
    slice.trim().to_string()
}

// ---------------------------------------------------------------------------
// generate_playwright_test
// ---------------------------------------------------------------------------

/// Generates a clean, runnable Playwright TypeScript test reproducing recorded navigations, clicks, and inputs.
pub fn generate_playwright_test(doc: &DcastDocument) -> String {
    let mut lines = Vec::new();
    let test_name = if doc.meta.title.trim().is_empty() {
        "reproduce domcast recording"
    } else {
        doc.meta.title.trim()
    };

    lines.push("import { test, expect } from '@playwright/test';".to_string());
    lines.push(String::new());
    lines.push(format!("test('{}', async ({{ page }}) => {{", escape_ts(test_name)));
    lines.push(format!(
        "  await page.setViewportSize({{ width: {}, height: {} }});",
        doc.meta.viewport.w, doc.meta.viewport.h
    ));
    lines.push(format!("  await page.goto('{}');", escape_ts(&doc.meta.url)));

    // Track coalesced pending input actions so typing character-by-character becomes a single `.fill()`.
    struct PendingInput {
        epoch: u32,
        node_id: u32,
        val: Option<String>,
        chk: Option<bool>,
        sel_idx: Option<usize>,
    }

    let mut pending_input: Option<PendingInput> = None;
    let mut current_url = doc.meta.url.clone();

    // Only what the user did. Form values are state: a value is the user's when it changes on
    // the focused element (a re-render's new inputs and values the page sets elsewhere are not),
    // and a checkbox the user's click toggled is that click. Until a document states its focus
    // (older files), every value counts.
    let mut focused: Option<(u32, u32)> = None;
    let mut focus_known: Option<u32> = None;
    // A click's own effect on the focused field (a form that clears its input on submit): the
    // first value change of a field other than the click's target after that click.
    let mut click_effect = false;
    // The last click, and whether a press came after it: one press is one click, so a click at
    // the same point right after it without a press is its activation (a label clicking its
    // control), not another user action.
    struct Click {
        t: u64,
        x: f64,
        y: f64,
        target: Option<(u32, u32)>,
    }
    let mut last_click: Option<Click> = None;
    let mut pressed_since_click = false;

    let flush_input =
        |lines: &mut Vec<String>, pending: &mut Option<PendingInput>, doc: &DcastDocument, t_ms: u64| {
            if let Some(p) = pending.take() {
                let locator = resolve_input_locator(doc, t_ms, p.node_id);
                if let Some(v) = p.val {
                    lines.push(format!("  await {locator}.fill('{}');", escape_ts(&v)));
                } else if let Some(checked) = p.chk {
                    if checked {
                        lines.push(format!("  await {locator}.check();"));
                    } else {
                        lines.push(format!("  await {locator}.uncheck();"));
                    }
                } else if let Some(idx) = p.sel_idx {
                    lines.push(format!(
                        "  await {locator}.selectOption({{ index: {idx} }});"
                    ));
                }
            }
        };

    for ev in &doc.events {
        match &ev.payload {
            EventPayload::Inp(inp) => {
                if focus_known == Some(inp.epoch) && focused != Some((inp.epoch, inp.id)) {
                    continue;
                }
                if inp.val.is_some() && std::mem::take(&mut click_effect) && last_click.as_ref().is_some_and(|c| c.target != Some((inp.epoch, inp.id))) {
                    continue;
                }
                let by_click = last_click.as_ref().is_some_and(|c| c.target == Some((inp.epoch, inp.id)) && ev.t.saturating_sub(c.t) <= 1000);
                if inp.val.is_none() && inp.sel.is_none() && inp.chk.is_some() && by_click {
                    continue;
                }
                if let Some(ref mut p) = pending_input
                    && p.epoch == inp.epoch
                    && p.node_id == inp.id
                {
                    if inp.val.is_some() {
                        p.val = inp.val.clone();
                    }
                    if inp.chk.is_some() {
                        p.chk = inp.chk;
                    }
                    if inp.sel.is_some() {
                        p.sel_idx = inp.sel;
                    }
                    continue;
                }
                flush_input(&mut lines, &mut pending_input, doc, ev.t);
                pending_input = Some(PendingInput {
                    epoch: inp.epoch,
                    node_id: inp.id,
                    val: inp.val.clone(),
                    chk: inp.chk,
                    sel_idx: inp.sel,
                });
            }
            EventPayload::Ptr(ptr) if ptr.k != PtrKind::Click => {
                if let Some(f) = ptr.focus {
                    focused = (f != 0).then_some((ptr.epoch, f));
                    focus_known = Some(ptr.epoch);
                }
                pressed_since_click |= ptr.k == PtrKind::Down;
            }
            EventPayload::Ptr(ptr) if ptr.k == PtrKind::Click => {
                if let Some(f) = ptr.focus {
                    focused = (f != 0).then_some((ptr.epoch, f));
                    focus_known = Some(ptr.epoch);
                }
                let target = ptr.id.map(|id| (ptr.epoch, id));
                let activation = !pressed_since_click
                    && last_click.as_ref().is_some_and(|c| ev.t.saturating_sub(c.t) <= 50 && (c.x - ptr.x).abs() < 1.0 && (c.y - ptr.y).abs() < 1.0);
                if !activation {
                    click_effect = true;
                }
                last_click = Some(Click { t: ev.t, x: ptr.x, y: ptr.y, target });
                pressed_since_click = false;
                if activation {
                    continue;
                }
                flush_input(&mut lines, &mut pending_input, doc, ev.t);
                if let Some(sel) = &ptr.sel
                    && !sel.trim().is_empty()
                {
                    lines.push(format!(
                        "  await page.locator('{}').click();",
                        escape_ts(sel.trim())
                    ));
                } else if let Some(label) = &ptr.label
                    && !label.trim().is_empty()
                {
                    lines.push(format!(
                        "  await page.getByText('{}', {{ exact: false }}).first().click();",
                        escape_ts(label.trim())
                    ));
                } else {
                    lines.push(format!(
                        "  await page.mouse.click({}, {});",
                        ptr.x.round() as i64,
                        ptr.y.round() as i64
                    ));
                }
            }
            EventPayload::Nav(nav) => {
                flush_input(&mut lines, &mut pending_input, doc, ev.t);
                if nav.url != current_url {
                    lines.push(format!(
                        "  await expect(page).toHaveURL('{}');",
                        escape_ts(&nav.url)
                    ));
                    current_url = nav.url.clone();
                }
            }
            _ => {}
        }
    }
    let last_t = doc.events.last().map(|e| e.t).unwrap_or(0);
    flush_input(&mut lines, &mut pending_input, doc, last_t);

    lines.push("});".to_string());
    lines.push(String::new());
    lines.join("\n")
}

fn resolve_input_locator(doc: &DcastDocument, t_ms: u64, node_id: u32) -> String {
    if let Ok(dom) = reconstruct_at(doc, t_ms)
        && let Some(VNode::Element { attrs, .. }) = dom.nodes.get(&node_id)
    {
        if let Some(id) = attrs.get("id")
            && !id.is_empty()
        {
            return format!("page.locator('#{}')", escape_ts(id));
        }
        if let Some(name) = attrs.get("name")
            && !name.is_empty()
        {
            return format!("page.locator('[name=\"{}\"]')", escape_ts(name));
        }
        if let Some(label) = attrs.get("aria-label")
            && !label.is_empty()
        {
            return format!("page.getByLabel('{}')", escape_ts(label));
        }
        if let Some(ph) = attrs.get("placeholder")
            && !ph.is_empty()
        {
            return format!("page.getByPlaceholder('{}')", escape_ts(ph));
        }
    }
    format!("page.locator('[data-domcast-id=\"{node_id}\"]')")
}

// ---------------------------------------------------------------------------
// verify_invariants
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvariantViolation {
    pub code: String,
    pub message: String,
}

impl InvariantViolation {
    fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Result of the offline integrity check behind `domcast verify`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyReport {
    pub ok: bool,
    pub sanitized: bool,
    pub violations: Vec<InvariantViolation>,
    /// Facts about the file that don't make it invalid (see [`verify_warnings`]).
    #[serde(default)]
    pub warnings: Vec<InvariantViolation>,
}

/// Checks invariants and the sanitized flag; `ok` requires both. Warnings don't affect `ok`.
pub fn verify_archive(archive: &DcastArchive) -> VerifyReport {
    let violations = verify_invariants(archive);
    let sanitized = archive.is_sanitized();
    VerifyReport {
        ok: violations.is_empty() && sanitized,
        sanitized,
        violations,
        warnings: verify_warnings(archive),
    }
}

/// What a valid file leaves out: `DOM_DEPTH_CLIPPED` when parts of the page were deeper than
/// the format's limit (elements marked [`CLIPPED_ATTR`], SCHEMA.md §1).
pub fn verify_warnings(archive: &DcastArchive) -> Vec<InvariantViolation> {
    let mut marked = BTreeSet::new();
    let mut scan = |n: &DomNode| {
        let mut todo = vec![n];
        while let Some(n) = todo.pop() {
            match n {
                DomNode::Element { id, attrs, children, .. } => {
                    if attrs.contains_key(CLIPPED_ATTR) {
                        marked.insert(*id);
                    }
                    todo.extend(children);
                }
                DomNode::ShadowRoot { children, .. } => todo.extend(children),
                DomNode::Frame { frame, .. } => todo.push(&frame.tree),
                _ => {}
            }
        }
    };
    let mut via_attr = BTreeSet::new();
    for ev in &archive.doc.events {
        match &ev.payload {
            EventPayload::Kf(kf) => scan(&kf.frame.tree),
            EventPayload::Mut(m) => {
                m.add.iter().for_each(|a| scan(&a.n));
                via_attr.extend(m.attr.iter().filter(|(_, name, v)| name == CLIPPED_ATTR && v.is_some()).map(|(id, ..)| *id));
            }
            _ => {}
        }
    }
    marked.extend(via_attr);
    if marked.is_empty() {
        return Vec::new();
    }
    vec![InvariantViolation::new(
        "DOM_DEPTH_CLIPPED",
        format!(
            "{} element(s) lost children deeper than {MAX_DOM_DEPTH} levels (marked {CLIPPED_ATTR}); the rest of the page is recorded",
            marked.len()
        ),
    )]
}

/// Validates all structural, security, and offline-asset invariants of a `.dcast` archive.
pub fn verify_invariants(archive: &DcastArchive) -> Vec<InvariantViolation> {
    let mut violations = Vec::new();
    let doc = &archive.doc;

    if doc.v != FORMAT_VERSION {
        violations.push(InvariantViolation::new(
            "BAD_VERSION",
            format!("expected v={FORMAT_VERSION}, got v={}", doc.v),
        ));
    }

    // Check monotonic timestamps.
    for pair in doc.events.windows(2) {
        if pair[0].t > pair[1].t {
            violations.push(InvariantViolation::new(
                "NON_MONOTONIC_TIMESTAMP",
                format!("event timestamp regressed: {}ms -> {}ms", pair[0].t, pair[1].t),
            ));
        }
    }

    violations.extend(crate::retime::verify_times(doc));

    // Check asset table integrity and pack offsets.
    let mut ranges: Vec<(u64, u64, &str)> = Vec::new();
    for (key, entry) in &doc.assets {
        match archive.assets.get(key) {
            None => {
                violations.push(InvariantViolation::new(
                    "MISSING_ASSET_BYTES",
                    format!("asset '{key}' missing from binary asset map"),
                ));
            }
            Some(bytes) => {
                // Assets are keyed by the hash of their raw bytes (16 hex chars; 64 also valid).
                let hex = |k: &str| (k.len() == 16 || k.len() == 64) && k.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
                if hex(key) {
                    let full = crate::codec::DcastArchive::asset_hash(bytes);
                    let ok = if key.len() == 16 { full == *key } else { hex::encode(<sha2::Sha256 as sha2::Digest>::digest(bytes)) == *key };
                    if !ok {
                        violations.push(InvariantViolation::new(
                            "ASSET_HASH_MISMATCH",
                            format!("asset '{key}': its (decoded) bytes hash to {full}"),
                        ));
                    }
                }
                // `len` is of the stored bytes; those of an encoded asset are not these.
                if entry.enc.is_none() && entry.len != bytes.len() as u64 {
                    violations.push(InvariantViolation::new(
                        "ASSET_LEN_MISMATCH",
                        format!(
                            "asset '{key}' header len={} != actual bytes={}",
                            entry.len,
                            bytes.len()
                        ),
                    ));
                }
                match entry.off.checked_add(entry.len) {
                    Some(end) => ranges.push((entry.off, end, key.as_str())),
                    None => violations.push(InvariantViolation::new(
                        "ASSET_OFFSET_OVERFLOW",
                        format!("asset '{key}' offset+len overflows u64"),
                    )),
                }
            }
        }
    }
    ranges.sort_by_key(|r| r.0);
    for pair in ranges.windows(2) {
        if pair[0].1 > pair[1].0 {
            violations.push(InvariantViolation::new(
                "ASSET_OVERLAP",
                format!("assets '{}' and '{}' have overlapping offsets", pair[0].2, pair[1].2),
            ));
        }
    }

    // Check audio track asset references.
    for track in &doc.audio {
        if !doc.assets.contains_key(&track.asset) {
            violations.push(InvariantViolation::new(
                "DANGLING_AUDIO_ASSET",
                format!("audio track '{}' references missing asset '{}'", track.id, track.asset),
            ));
        }
    }

    violations.extend(verify_mutation_consistency(&archive.doc));

    // Stylesheet text is resolved when the archive is decoded: a reference left is one whose
    // `text/css` asset is missing or not UTF-8.
    let mut dangling = Vec::new();
    crate::sheet_text::for_each_sheet_text(&mut doc.clone(), |v| {
        if let Some(h) = crate::sheet_text::sheet_text_ref(v) {
            dangling.push(h.to_owned());
        }
    });
    for h in dangling {
        violations.push(InvariantViolation::new(
            "DANGLING_STYLESHEET_TEXT",
            format!("stylesheet text references asset '{h}', which is missing or not UTF-8 text"),
        ));
    }

    // Walk events for security & offline subresource invariants.
    let mut elements = crate::urls::ElementIndex::default();
    for ev in &doc.events {
        match &ev.payload {
            EventPayload::Kf(kf) => {
                elements.add_tree(&kf.frame.tree);
                verify_frame_invariants(doc, &kf.frame, ev.t, &mut violations);
            }
            EventPayload::Mut(m) => {
                for add in &m.add {
                    elements.add_tree(&add.n);
                    verify_node_invariants(doc, &add.n, ev.t, &mut violations);
                }
                for (id, name, val) in &m.attr {
                    if let Some(v) = val {
                        let unpacked: Vec<String> = match elements.subresource_attr(*id, name) {
                            crate::urls::UrlAttr::None => Vec::new(),
                            crate::urls::UrlAttr::Single => vec![v.clone()],
                            crate::urls::UrlAttr::Srcset => crate::urls::parse_srcset(v).into_iter().map(|c| c.url).collect(),
                        };
                        for u in unpacked.iter().filter(|u| !crate::urls::is_self_contained_url(u)) {
                            violations.push(InvariantViolation::new(
                                "EXTERNAL_SUBRESOURCE_URL",
                                format!("@{:.2}s node n{id} sets {name}='{u}' (not a packed asset)", ev.t as f64 / 1000.0),
                            ));
                        }
                    }
                    if is_forbidden_attr("", name) {
                        violations.push(InvariantViolation::new(
                            "FORBIDDEN_ATTR",
                            format!("@{:.2}s node n{id} sets forbidden attr '{name}'", ev.t as f64 / 1000.0),
                        ));
                    }
                    if let Some(v) = val {
                        if is_uri_attr(name) && has_forbidden_uri(v) {
                            violations.push(InvariantViolation::new(
                                "FORBIDDEN_URI",
                                format!("@{:.2}s node n{id} attr '{name}' has forbidden URI", ev.t as f64 / 1000.0),
                            ));
                        }
                        if name.eq_ignore_ascii_case("style") {
                            verify_css_invariants(doc, v, ev.t, &mut violations);
                        }
                        verify_dcast_refs_in_str(doc, v, ev.t, &mut violations);
                    }
                }
            }
            EventPayload::Css(c) => {
                if let Some(css) = &c.css {
                    verify_css_invariants(doc, css, ev.t, &mut violations);
                }
                if let Some(rule) = &c.rule {
                    verify_css_invariants(doc, rule, ev.t, &mut violations);
                }
            }
            EventPayload::Can(can) if !doc.assets.contains_key(&can.asset) => {
                violations.push(InvariantViolation::new(
                    "DANGLING_CANVAS_ASSET",
                    format!(
                        "@{:.2}s canvas n{} references missing asset '{}'",
                        ev.t as f64 / 1000.0,
                        can.id,
                        can.asset
                    ),
                ));
            }
            EventPayload::Aud(aud) if !doc.assets.contains_key(&aud.a) => {
                violations.push(InvariantViolation::new(
                    "DANGLING_AUDIO_ASSET",
                    format!("@{:.2}s audio references missing asset '{}'", ev.t as f64 / 1000.0, aud.a),
                ));
            }
            EventPayload::Tile(tile) => {
                if let Some(a) = tile.a.as_ref().filter(|a| !doc.assets.contains_key(*a)) {
                    violations.push(InvariantViolation::new(
                        "DANGLING_TILE_ASSET",
                        format!("@{:.2}s tile n{} references missing asset '{}'", ev.t as f64 / 1000.0, tile.id, a),
                    ));
                }
            }
            _ => {}
        }
    }
    verify_document_element(doc, &mut violations);

    violations
}

/// A document's children are at most one element (its `documentElement`, the keyframe's) plus
/// doctype and comments, at every instant: a text node or a second element there means events of
/// another document were attributed to this one (`BAD_DOCUMENT_ELEMENT`); a replay would make, e.g.,
/// a `<head>` its document element.
fn verify_document_element(doc: &DcastDocument, violations: &mut Vec<InvariantViolation>) {
    // The current keyframe's document: its id, root element tag and element children.
    let mut cur: Option<(u32, String, BTreeSet<u32>)> = None;
    let mut bad = |t: u64, what: String| {
        violations.push(InvariantViolation::new("BAD_DOCUMENT_ELEMENT", format!("@{:.2}s the document {what}", t as f64 / 1000.0)));
    };
    for ev in &doc.events {
        match &ev.payload {
            EventPayload::Kf(kf) => {
                let DomNode::Element { id, children, .. } = &kf.frame.tree else { continue };
                let elems: Vec<&DomNode> = children.iter().filter(|c| matches!(c, DomNode::Element { .. })).collect();
                if children.iter().any(|c| matches!(c, DomNode::Text { .. })) || elems.len() > 1 {
                    bad(ev.t, "has a text child or more than one element in its keyframe".into());
                }
                let tag = match elems.first() {
                    Some(DomNode::Element { tag, .. }) => tag.clone(),
                    _ => String::new(),
                };
                cur = Some((*id, tag, elems.iter().map(|e| e.id()).collect()));
            }
            EventPayload::Mut(m) => {
                let Some((root, tag, elems)) = cur.as_mut() else { continue };
                for id in &m.rem {
                    elems.remove(id);
                }
                for a in m.add.iter().filter(|a| a.p == *root) {
                    match &a.n {
                        DomNode::Text { .. } => bad(ev.t, "gains a text node".into()),
                        DomNode::Element { id, tag: t, .. } => {
                            elems.insert(*id);
                            if elems.len() > 1 {
                                bad(ev.t, format!("gains a second element <{t}>"));
                            } else if !tag.is_empty() && t != tag {
                                bad(ev.t, format!("element becomes <{t}> (was <{tag}>)"));
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

fn verify_frame_invariants(
    doc: &DcastDocument,
    frame: &FrameSnapshot,
    t_ms: u64,
    violations: &mut Vec<InvariantViolation>,
) {
    if frame.url.starts_with("chrome-error://") {
        violations.push(InvariantViolation::new(
            "ERROR_PAGE",
            format!("@{:.2}s the document is the browser's error page (the page failed to load)", t_ms as f64 / 1000.0),
        ));
    }
    for sheet in &frame.sheets {
        verify_css_invariants(doc, &sheet.css, t_ms, violations);
    }
    verify_node_invariants(doc, &frame.tree, t_ms, violations);
}

fn verify_css_invariants(
    doc: &DcastDocument,
    css: &str,
    t_ms: u64,
    violations: &mut Vec<InvariantViolation>,
) {
    if css_has_forbidden_uri(css) {
        violations.push(InvariantViolation::new(
            "FORBIDDEN_CSS_URI",
            format!("@{:.2}s stylesheet contains forbidden URI scheme", t_ms as f64 / 1000.0),
        ));
    }
    for url in extract_css_urls(css) {
        if !crate::urls::is_self_contained_url(&url) {
            violations.push(InvariantViolation::new(
                "EXTERNAL_CSS_URL",
                format!("@{:.2}s CSS references '{url}' (not a packed asset)", t_ms as f64 / 1000.0),
            ));
        } else if let Some(hash) = url.strip_prefix(ASSET_URL_PREFIX)
            && !doc.assets.contains_key(hash)
        {
            violations.push(InvariantViolation::new(
                "DANGLING_ASSET_URL",
                format!("@{:.2}s CSS references missing asset '{hash}'", t_ms as f64 / 1000.0),
            ));
        }
    }
}

/// What a player would refuse or have to fetch in one node tree (part of [`verify_invariants`]).
pub fn verify_node_invariants(
    doc: &DcastDocument,
    node: &DomNode,
    t_ms: u64,
    violations: &mut Vec<InvariantViolation>,
) {
    match node {
        DomNode::Element {
            id,
            tag,
            attrs,
            children,
            ns,
        } => {
            if is_forbidden_tag(tag) {
                violations.push(InvariantViolation::new(
                    "FORBIDDEN_TAG",
                    format!("@{:.2}s node n{id} has forbidden tag '<{tag}>'", t_ms as f64 / 1000.0),
                ));
            }
            let lower_tag = tag.to_ascii_lowercase();
            if lower_tag == "meta" && is_forbidden_meta(attrs) {
                violations.push(InvariantViolation::new(
                    "FORBIDDEN_META",
                    format!("@{:.2}s node n{id} has forbidden <meta http-equiv>", t_ms as f64 / 1000.0),
                ));
            }
            for (k, v) in attrs {
                if is_forbidden_attr(tag, k) {
                    violations.push(InvariantViolation::new(
                        "FORBIDDEN_ATTR",
                        format!("@{:.2}s node n{id} has forbidden attr '{k}'", t_ms as f64 / 1000.0),
                    ));
                }
                if is_uri_attr(k) && has_forbidden_uri(v) {
                    violations.push(InvariantViolation::new(
                        "FORBIDDEN_URI",
                        format!("@{:.2}s node n{id} attr '{k}' has forbidden URI", t_ms as f64 / 1000.0),
                    ));
                }
                if k.eq_ignore_ascii_case("style") {
                    verify_css_invariants(doc, v, t_ms, violations);
                }
                if crate::urls::inert_in_replay(&lower_tag, &k.to_ascii_lowercase()) {
                    violations.push(InvariantViolation::new(
                        "INERT_URL_KEPT",
                        format!("@{:.2}s <{tag} {k}> would make a replay fetch (inert in a replay)", t_ms as f64 / 1000.0),
                    ));
                }
                // Subresource URLs must be packed or self-contained (navigation URLs load nothing).
                let unpacked: Vec<String> = match crate::urls::subresource_attr(&lower_tag, &k.to_ascii_lowercase(), *ns) {
                    crate::urls::UrlAttr::None => Vec::new(),
                    crate::urls::UrlAttr::Single => vec![v.clone()],
                    crate::urls::UrlAttr::Srcset => crate::urls::parse_srcset(v).into_iter().map(|c| c.url).collect(),
                };
                for u in unpacked.iter().filter(|u| !crate::urls::is_self_contained_url(u)) {
                    violations.push(InvariantViolation::new(
                        "EXTERNAL_SUBRESOURCE_URL",
                        format!("@{:.2}s <{tag} {k}> references '{u}' (not a packed asset)", t_ms as f64 / 1000.0),
                    ));
                }
                verify_dcast_refs_in_str(doc, v, t_ms, violations);
            }
            if lower_tag == "style" {
                for c in children {
                    if let DomNode::Text { text, .. } = c {
                        verify_css_invariants(doc, text, t_ms, violations);
                    }
                }
            }
            for c in children {
                verify_node_invariants(doc, c, t_ms, violations);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                verify_node_invariants(doc, c, t_ms, violations);
            }
        }
        DomNode::Frame { frame, .. } => {
            verify_frame_invariants(doc, frame, t_ms, violations);
        }
        DomNode::Doctype { .. } | DomNode::Text { .. } | DomNode::Comment { .. } => {}
    }
}

/// An `add` of a node that is still live (attached, and not removed by the same mutation) would
/// duplicate it in a player that builds the subtree anew: recorders must emit a move as
/// `rem` + `add`. Checked by replaying the timeline.
pub fn verify_mutation_consistency(doc: &DcastDocument) -> Vec<InvariantViolation> {
    let mut out = Vec::new();
    let mut vd: Option<VirtualDom> = None;
    for ev in &doc.events {
        if let (EventPayload::Mut(m), Some(dom)) = (&ev.payload, vd.as_ref())
            && m.epoch == dom.epoch
        {
            let removed: BTreeSet<u32> = m.rem.iter().copied().collect();
            let live = |mut id: u32| -> bool {
                // Attached to the document root, with no ancestor-or-self removed by this `mut`.
                loop {
                    if removed.contains(&id) {
                        return false;
                    }
                    if id == dom.root_id {
                        return true;
                    }
                    match dom.nodes.get(&id).and_then(|n| n.parent()) {
                        Some(p) => id = p,
                        None => return false,
                    }
                }
            };
            for add in &m.add {
                let mut ids = BTreeSet::new();
                collect_dom_node_ids(&add.n, &mut ids);
                if let Some(id) = ids.into_iter().find(|id| dom.nodes.contains_key(id) && live(*id)) {
                    out.push(InvariantViolation::new(
                        "ADD_EXISTING_NODE",
                        format!("@{:.2}s mut adds n{id}, which is still live (a move must remove it first)", ev.t as f64 / 1000.0),
                    ));
                }
            }
        }
        match &ev.payload {
            EventPayload::Kf(kf) => vd = Some(VirtualDom::from_frame(kf.epoch, &kf.frame)),
            _ => {
                if let Some(dom) = vd.as_mut() {
                    dom.apply_event(ev);
                }
            }
        }
    }
    out
}

fn verify_dcast_refs_in_str(
    doc: &DcastDocument,
    s: &str,
    t_ms: u64,
    violations: &mut Vec<InvariantViolation>,
) {
    let mut rest = s;
    while let Some(idx) = rest.find(ASSET_URL_PREFIX) {
        let after = &rest[idx + ASSET_URL_PREFIX.len()..];
        let hash: String = after
            .chars()
            .take_while(|c| c.is_ascii_hexdigit())
            .collect();
        if !hash.is_empty() && !doc.assets.contains_key(&hash) {
            violations.push(InvariantViolation::new(
                "DANGLING_ASSET_URL",
                format!("@{:.2}s references missing asset '{hash}'", t_ms as f64 / 1000.0),
            ));
        }
        rest = &after[hash.len()..];
    }
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_html_attr(s: &str) -> String {
    escape_html(s).replace('"', "&quot;")
}

fn escape_ts(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\'', "\\'")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}
