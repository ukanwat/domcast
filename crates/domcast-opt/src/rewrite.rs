//! One code path for every `patch` op: which nodes a rule applies to ([`Scope`]) and a single
//! timeline walker that hands every representation of those nodes to an op ([`Rewriter`]).
//!
//! # Principle
//!
//! A selector rule applies to the *state* of the page, not to individual events. Pass 1 replays
//! the timeline with domcast-format's reconstructor and evaluates the selector against the
//! reconstructed state after every keyframe and every mutation batch. An element that matches
//! at any moment (in the op's range) is *matched*; every node that is ever inside a matched
//! element is *inside*. Nodes keep their identity for the life of a navigation epoch, so pass 2
//! can rewrite every place such a node's content is carried: keyframe trees, added subtrees,
//! text and attribute changes, form values, and click labels/locators. Nodes added later, text
//! that changes later, and elements that only match after an attribute change are all covered.
//!
//! Iframe documents arrive as whole snapshots inside a keyframe or an added subtree, so the
//! selector is evaluated on each such snapshot as it stands (or, inside a matched element, the
//! whole snapshot is in scope).
//!
//! Pass 1 is incremental when the selector's matches depend only on an element and its
//! ancestors; a differential test checks it against full evaluation (`tests` below).

use domcast_format::{
    DcastDocument, DcastEvent, DomNode, ElementView, EventPayload, FrameSnapshot, InputState, MatchDependency,
    PtrEvent, SelectorList, VNode, VirtualDom,
};
use std::collections::{BTreeMap, HashMap, HashSet};

/// A node identity: (navigation epoch, node id).
pub(crate) type Key = (u32, u32);

/// Epoch used for nodes of iframe snapshots, whose ids are local to the snapshot.
const FRAME_EPOCH: u32 = u32::MAX;

/// How pass 1 evaluates a selector over the timeline (same result; see `of_selector_with`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Eval {
    /// The reference: the whole page at every moment (used to check `Incremental`).
    #[cfg_attr(not(test), allow(dead_code))]
    Full,
    Incremental,
}

/// The nodes a rule applies to.
pub(crate) enum Scope {
    /// Unscoped text rules (`replace`, `redact --match`, `preset:pii`): every node.
    All,
    Selector {
        sel: SelectorList,
        matched: HashSet<Key>,
        inside: HashSet<Key>,
    },
}

impl Scope {
    /// Pass 1: the elements matching `sel` at any moment of `range`, and every node ever inside them.
    pub(crate) fn of_selector(doc: &DcastDocument, sel: SelectorList, range: Option<[u64; 2]>) -> Self {
        Self::of_selector_with(doc, sel, range, Eval::Incremental)
    }

    /// The moments evaluated are the state at the start of the range and the state after every
    /// event in it (the state only changes at events). [`Eval::Full`] evaluates the selector on
    /// the whole page at each of them; [`Eval::Incremental`] gets the same result by
    /// re-evaluating only what can have changed: with a selector that depends only on an element
    /// and its ancestors ([`MatchDependency::SelfAndAncestors`]), a mutation batch can change
    /// the match of exactly the nodes in the subtrees it added and under the elements whose
    /// attributes it changed (removals only take nodes away, and matches are a union over
    /// time). Any other dependency, a keyframe, or an epoch change re-evaluates the whole page.
    /// Events other than keyframes and mutations do not change elements or attributes.
    pub(crate) fn of_selector_with(doc: &DcastDocument, sel: SelectorList, range: Option<[u64; 2]>, eval: Eval) -> Self {
        let mut walk = ScopeWalk::new(sel, range, eval);
        for ev in &doc.events {
            if let Some([_, t2]) = range
                && ev.t > t2
            {
                break;
            }
            walk.observe(ev);
        }
        walk.scope
    }

    pub(crate) fn matched(&self, key: Key) -> bool {
        match self {
            Scope::All => false,
            Scope::Selector { matched, .. } => matched.contains(&key),
        }
    }

    pub(crate) fn inside(&self, key: Key) -> bool {
        match self {
            Scope::All => true,
            Scope::Selector { inside, .. } => inside.contains(&key),
        }
    }

    /// Number of distinct elements the rule matched.
    pub(crate) fn matched_count(&self) -> usize {
        match self {
            Scope::All => 0,
            Scope::Selector { matched, .. } => matched.iter().filter(|k| k.0 != FRAME_EPOCH).count(),
        }
    }

    /// The scope inside an iframe snapshot: the selector evaluated on that snapshot's tree.
    fn for_frame(&self, frame: &FrameSnapshot) -> Scope {
        match self {
            Scope::All => Scope::All,
            Scope::Selector { sel, .. } => {
                let mut matched = HashSet::new();
                let mut inside = HashSet::new();
                collect_tree(&frame.tree, sel, &mut Vec::new(), false, &mut matched, &mut inside);
                Scope::Selector { sel: sel.clone(), matched, inside }
            }
        }
    }
}

/// Pass 1 one event at a time: the state so far and the scope it has grown (a union over time,
/// so it only grows). [`Scope::of_selector`] runs it over a whole file; a live patch runs it on
/// each event as it is produced, before the event is rewritten.
pub(crate) struct ScopeWalk {
    pub(crate) scope: Scope,
    /// The state after the last event observed (the op's input, before this op rewrites it).
    pub(crate) dom: Option<VirtualDom>,
    range: Option<[u64; 2]>,
    incremental: bool,
    entered: bool,
    evaluated_epoch: Option<u32>,
}

impl ScopeWalk {
    pub(crate) fn new(sel: SelectorList, range: Option<[u64; 2]>, eval: Eval) -> Self {
        let incremental = eval == Eval::Incremental && sel.dependency() == MatchDependency::SelfAndAncestors;
        Self {
            scope: Scope::Selector { sel, matched: HashSet::new(), inside: HashSet::new() },
            dom: None,
            range,
            incremental,
            entered: false,
            evaluated_epoch: None,
        }
    }

    /// Applies `ev` to the state and adds what matches after it (when `ev` is in the range).
    pub(crate) fn observe(&mut self, ev: &DcastEvent) {
        let Scope::Selector { sel, matched, inside } = &mut self.scope else { return };
        let range = self.range;
        if !self.entered && in_range(ev.t, range) {
            self.entered = true;
            // The state at the start of the range (before this event).
            if let Some(d) = &self.dom {
                collect_state(d, sel, matched, inside);
                self.evaluated_epoch = Some(d.epoch);
            }
        }
        match &ev.payload {
            EventPayload::Kf(kf) => self.dom = Some(VirtualDom::from_frame(kf.epoch, &kf.frame)),
            _ => {
                if let Some(d) = self.dom.as_mut() {
                    // A tree belongs to the epoch of its keyframe: a navigation only takes
                    // effect with the keyframe that follows it (`SCHEMA.md` §4), so the old
                    // page is never relabelled with the new epoch's ids.
                    let epoch = d.epoch;
                    d.apply_event(ev);
                    d.epoch = epoch;
                    // Only elements and attributes matter here.
                    d.logs.clear();
                    d.net.clear();
                }
            }
        }
        if !in_range(ev.t, range) {
            return;
        }
        let Some(d) = &self.dom else { return };
        let full = !self.incremental || matches!(ev.payload, EventPayload::Kf(_)) || self.evaluated_epoch != Some(d.epoch);
        if full {
            collect_state(d, sel, matched, inside);
            self.evaluated_epoch = Some(d.epoch);
        } else if let EventPayload::Mut(m) = &ev.payload
            && m.epoch == d.epoch
        {
            let roots = m.add.iter().map(|a| a.n.id()).chain(m.attr.iter().map(|(id, _, _)| *id));
            for root in roots {
                collect_subtree(d, root, sel, matched, inside);
            }
        }
    }
}

fn collect_state(d: &VirtualDom, sel: &SelectorList, matched: &mut HashSet<Key>, inside: &mut HashSet<Key>) {
    let mut ancestors: Vec<u32> = Vec::new();
    walk_state(d, d.root_id, sel, &mut ancestors, false, matched, inside);
}

/// Re-evaluates the subtree at `root` in the current state, given its current ancestors.
fn collect_subtree(d: &VirtualDom, root: u32, sel: &SelectorList, matched: &mut HashSet<Key>, inside: &mut HashSet<Key>) {
    if !d.nodes.contains_key(&root) {
        return;
    }
    // Ancestor elements, outermost first, and whether one of them matches now.
    let mut ancestors: Vec<u32> = d
        .ancestors_of(root)
        .into_iter()
        .rev()
        .filter(|a| matches!(d.nodes.get(a), Some(VNode::Element { .. })))
        .collect();
    let within = (0..ancestors.len()).any(|i| element_matches(d, ancestors[i], &ancestors[..i], sel));
    walk_state(d, root, sel, &mut ancestors, within, matched, inside);
}

fn element_matches(d: &VirtualDom, id: u32, ancestors: &[u32], sel: &SelectorList) -> bool {
    let Some(VNode::Element { tag, attrs, .. }) = d.nodes.get(&id) else { return false };
    let anc: Vec<ElementView<'_>> = ancestors
        .iter()
        .rev()
        .filter_map(|a| match d.nodes.get(a) {
            Some(VNode::Element { tag, attrs, .. }) => Some(ElementView { tag, attrs }),
            _ => None,
        })
        .collect();
    sel.matches(ElementView { tag, attrs }, &anc)
}

fn walk_state(
    d: &VirtualDom,
    id: u32,
    sel: &SelectorList,
    ancestors: &mut Vec<u32>,
    within: bool,
    matched: &mut HashSet<Key>,
    inside: &mut HashSet<Key>,
) {
    let Some(node) = d.nodes.get(&id) else { return };
    let mut now_within = within;
    if let VNode::Element { tag, attrs, .. } = node {
        let anc: Vec<ElementView<'_>> = ancestors
            .iter()
            .rev()
            .filter_map(|a| match d.nodes.get(a) {
                Some(VNode::Element { tag, attrs, .. }) => Some(ElementView { tag, attrs }),
                _ => None,
            })
            .collect();
        if sel.matches(ElementView { tag, attrs }, &anc) {
            matched.insert((d.epoch, id));
            now_within = true;
        }
    }
    if now_within {
        inside.insert((d.epoch, id));
    }
    if let Some(children) = node.children() {
        let is_el = matches!(node, VNode::Element { .. });
        if is_el {
            ancestors.push(id);
        }
        for &c in children {
            walk_state(d, c, sel, ancestors, now_within, matched, inside);
        }
        if is_el {
            ancestors.pop();
        }
    }
}

type AncestorAttrs = Vec<(String, BTreeMap<String, String>)>;

fn collect_tree(
    node: &DomNode,
    sel: &SelectorList,
    ancestors: &mut AncestorAttrs,
    within: bool,
    matched: &mut HashSet<Key>,
    inside: &mut HashSet<Key>,
) {
    let mut now_within = within;
    if let DomNode::Element { id, tag, attrs, .. } = node {
        let anc: Vec<ElementView<'_>> =
            ancestors.iter().rev().map(|(t, a)| ElementView { tag: t, attrs: a }).collect();
        if sel.matches(ElementView { tag, attrs }, &anc) {
            matched.insert((FRAME_EPOCH, *id));
            now_within = true;
        }
    }
    if now_within {
        inside.insert((FRAME_EPOCH, node.id()));
    }
    match node {
        DomNode::Element { tag, attrs, children, .. } => {
            ancestors.push((tag.clone(), attrs.clone()));
            for c in children {
                collect_tree(c, sel, ancestors, now_within, matched, inside);
            }
            ancestors.pop();
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                collect_tree(c, sel, ancestors, now_within, matched, inside);
            }
        }
        _ => {}
    }
}

/// What a node means to the rule: matched by the selector, or inside a matched element.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Hit {
    pub matched: bool,
    pub inside: bool,
    /// The node's identity, for rules that track fields (see `fields.rs`): in an iframe's
    /// document too, under the page's epoch (the recorder's node ids are page-wide).
    pub key: Key,
}

/// An op, applied to every representation of the nodes in its scope.
pub(crate) trait Rewriter {
    /// A keyframe or a mutation batch begins; its nodes follow.
    fn batch(&mut self, _keyframe: bool) {}
    /// An element in a keyframe tree or an added subtree. Return false to drop it with its subtree.
    fn element(&mut self, _hit: Hit, _tag: &str, _attrs: &mut BTreeMap<String, String>) -> bool {
        true
    }
    /// A text node's content (in a tree, or a text change).
    fn text(&mut self, _hit: Hit, _text: &mut String) {}
    /// An attribute change (`None` = removed). Return false to drop the change.
    fn attr_change(&mut self, _hit: Hit, _name: &str, _val: &mut Option<String>) -> bool {
        true
    }
    /// A form value (keyframe input state or `inp` event).
    fn input_value(&mut self, _hit: Hit, _val: &mut Option<String>) {}
    /// A pointer event aimed at a node in scope (labels and locators describe its content).
    fn pointer(&mut self, _ptr: &mut PtrEvent) {}
    /// A stylesheet of an iframe document whose `<iframe>` has `hit`.
    fn frame_sheet(&mut self, _hit: Hit, _css: &mut String) {}
    /// An iframe document (its url, title and stylesheets; its tree is handled node by node).
    fn frame(&mut self, _hit: Hit, _frame: &mut FrameSnapshot) {}
    /// A node's pixels or playback: a `can` bitmap, a `tile` frame (its whole track goes with
    /// it, as scope is a union over time) or a `media` state. Return false to drop it.
    fn canvas(&mut self, _hit: Hit) -> bool {
        true
    }
}

/// Pass 2: replays the timeline and hands every representation of every node to `rw`. Events
/// outside `range` are left as they are unless `all_time` (redaction applies to the whole file:
/// a node that matched is erased wherever its content appears).
pub(crate) fn rewrite_timeline(
    doc: &mut DcastDocument,
    scope: &Scope,
    rw: &mut dyn Rewriter,
    range: Option<[u64; 2]>,
    all_time: bool,
) {
    let mut walk = RewriteWalk::default();
    let mut orig: Option<VirtualDom> = None;
    let mut keep = vec![true; doc.events.len()];
    for (i, ev) in doc.events.iter_mut().enumerate() {
        // The original state after this event (anchors for re-linking `prev` siblings).
        match &ev.payload {
            EventPayload::Kf(kf) => orig = Some(VirtualDom::from_frame(kf.epoch, &kf.frame)),
            _ => {
                if let Some(d) = orig.as_mut() {
                    d.apply_event(ev);
                }
            }
        }
        if !all_time && !in_range(ev.t, range) {
            continue;
        }
        keep[i] = walk.event(ev, scope, rw, orig.as_ref());
    }
    let mut keep = keep.into_iter();
    doc.events.retain(|ev| keep.next().unwrap_or(true) && !is_empty(ev));
}

/// An event a rewrite left with nothing to say.
pub(crate) fn is_empty(ev: &DcastEvent) -> bool {
    match &ev.payload {
        EventPayload::Mut(m) => m.is_empty(),
        EventPayload::Inp(inp) => inp.val.is_none() && inp.chk.is_none() && inp.sel.is_none(),
        EventPayload::Can(can) => can.asset.is_empty(),
        _ => false,
    }
}

/// Pass 2 one event at a time: what the rewritten stream dropped so far.
#[derive(Default)]
pub(crate) struct RewriteWalk {
    /// Nodes dropped from the patched stream (removed elements and everything under them).
    gone: HashSet<Key>,
}

impl RewriteWalk {
    /// Rewrites `ev` in place; false if it is to be dropped (a tile frame or media state of a
    /// dropped node, or an event left empty). `orig` is the op's input state after `ev`.
    pub(crate) fn event(&mut self, ev: &mut DcastEvent, scope: &Scope, rw: &mut dyn Rewriter, orig: Option<&VirtualDom>) -> bool {
        let gone = &mut self.gone;
        match &mut ev.payload {
            EventPayload::Kf(kf) => {
                let e = kf.epoch;
                rw.batch(true);
                gone.retain(|k| k.0 != e);
                rewrite_tree(&mut kf.frame.tree, e, e, scope, rw, gone);
                rewrite_inputs(&mut kf.frame.inputs, e, e, scope, rw, gone);
                kf.frame.top_layer.retain(|t| !gone.contains(&(e, t.id)));
            }
            EventPayload::Mut(m) => {
                let e = m.epoch;
                rw.batch(false);
                m.rem.retain(|id| !gone.contains(&(e, *id)));
                let batch: HashMap<u32, usize> =
                    m.add.iter().enumerate().map(|(i, a)| (a.n.id(), i)).collect();
                let adds = std::mem::take(&mut m.add);
                for (i, mut add) in adds.into_iter().enumerate() {
                    if gone.contains(&(e, add.p)) {
                        mark_gone(&add.n, e, gone);
                        continue;
                    }
                    if !rewrite_tree(&mut add.n, e, e, scope, rw, gone) {
                        continue;
                    }
                    if let Some(prev) = add.prev
                        && gone.contains(&(e, prev))
                    {
                        add.prev = relink_prev(orig, e, add.p, add.n.id(), i, &batch, gone);
                    }
                    m.add.push(add);
                }
                m.txt.retain_mut(|(id, text)| {
                    if gone.contains(&(e, *id)) {
                        return false;
                    }
                    rw.text(hit(scope, (e, *id)), text);
                    true
                });
                m.attr.retain_mut(|(id, name, val)| {
                    if gone.contains(&(e, *id)) {
                        return false;
                    }
                    rw.attr_change(hit(scope, (e, *id)), name, val)
                });
                if let Some(top) = m.top.as_mut() {
                    top.retain(|t| !gone.contains(&(e, t.id)));
                }
            }
            EventPayload::Inp(inp) => {
                let k = (inp.epoch, inp.id);
                if gone.contains(&k) {
                    inp.val = None;
                    inp.chk = None;
                    inp.sel = None;
                } else {
                    rw.input_value(hit(scope, k), &mut inp.val);
                }
            }
            EventPayload::Can(can) => {
                let k = (can.epoch, can.id);
                if gone.contains(&k) || !rw.canvas(hit(scope, k)) {
                    can.asset.clear();
                }
            }
            EventPayload::Tile(tile) => {
                let k = (tile.epoch, tile.id);
                return !gone.contains(&k) && rw.canvas(hit(scope, k));
            }
            EventPayload::Media(media) => {
                let k = (media.epoch, media.id);
                return !gone.contains(&k) && rw.canvas(hit(scope, k));
            }
            EventPayload::Ptr(ptr) => {
                if let Some(id) = ptr.id
                    && scope.inside((ptr.epoch, id))
                {
                    rw.pointer(ptr);
                }
            }
            _ => {}
        }
        !is_empty(ev)
    }
}

fn hit(scope: &Scope, key: Key) -> Hit {
    hit_in(scope, key, key.0)
}

/// `hit` for a node of a tree of page `page` (`key` is its identity in the scope).
fn hit_in(scope: &Scope, key: Key, page: u32) -> Hit {
    Hit { matched: scope.matched(key), inside: scope.inside(key), key: (page, key.1) }
}

/// Rewrites one tree in place; false if its root is dropped.
fn rewrite_tree(node: &mut DomNode, epoch: u32, page: u32, scope: &Scope, rw: &mut dyn Rewriter, gone: &mut HashSet<Key>) -> bool {
    let key = (epoch, node.id());
    let h = hit_in(scope, key, page);
    match node {
        DomNode::Text { text, .. } => {
            gone.remove(&key);
            rw.text(h, text);
            true
        }
        DomNode::Element { tag, attrs, children, .. } => {
            if !rw.element(h, tag, attrs) {
                mark_gone(node, epoch, gone);
                return false;
            }
            gone.remove(&key);
            children.retain_mut(|c| rewrite_tree(c, epoch, page, scope, rw, gone));
            true
        }
        DomNode::ShadowRoot { children, .. } => {
            gone.remove(&key);
            children.retain_mut(|c| rewrite_tree(c, epoch, page, scope, rw, gone));
            true
        }
        DomNode::Frame { frame, .. } => {
            gone.remove(&key);
            // A frame inside a matched element is entirely in scope; otherwise the selector is
            // evaluated on the frame's own document.
            let local = if h.inside { Scope::All } else { scope.for_frame(frame) };
            for s in &mut frame.sheets {
                rw.frame_sheet(h, &mut s.css);
            }
            rw.frame(h, frame);
            let mut local_gone = HashSet::new();
            rewrite_tree(&mut frame.tree, FRAME_EPOCH, page, &local, rw, &mut local_gone);
            rewrite_inputs(&mut frame.inputs, FRAME_EPOCH, page, &local, rw, &local_gone);
            frame.top_layer.retain(|t| !local_gone.contains(&(FRAME_EPOCH, t.id)));
            true
        }
        _ => {
            gone.remove(&key);
            true
        }
    }
}

fn rewrite_inputs(inputs: &mut Vec<InputState>, epoch: u32, page: u32, scope: &Scope, rw: &mut dyn Rewriter, gone: &HashSet<Key>) {
    inputs.retain_mut(|inp| {
        let k = (epoch, inp.id);
        if gone.contains(&k) {
            return false;
        }
        rw.input_value(hit_in(scope, k, page), &mut inp.val);
        true
    });
}

fn mark_gone(node: &DomNode, epoch: u32, gone: &mut HashSet<Key>) {
    gone.insert((epoch, node.id()));
    if let Some(children) = node.children() {
        for c in children {
            mark_gone(c, epoch, gone);
        }
    }
}

/// A new `prev` for an added node whose recorded previous sibling was dropped: the nearest
/// earlier sibling in the original state that is still present and already inserted.
fn relink_prev(
    orig: Option<&VirtualDom>,
    epoch: u32,
    parent: u32,
    id: u32,
    batch_index: usize,
    batch: &HashMap<u32, usize>,
    gone: &HashSet<Key>,
) -> Option<u32> {
    let siblings = orig?.nodes.get(&parent)?.children()?;
    let pos = siblings.iter().position(|&s| s == id)?;
    siblings[..pos]
        .iter()
        .rev()
        .copied()
        .find(|s| !gone.contains(&(epoch, *s)) && batch.get(s).is_none_or(|&j| j < batch_index))
}

pub(crate) fn in_range(t_ms: u64, range: Option<[u64; 2]>) -> bool {
    match range {
        None => true,
        Some([t1, t2]) => t_ms >= t1 && t_ms <= t2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use domcast_format::DcastEvent;
    use serde_json::{Value, json};

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn pick(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
    }

    fn kf(t: u64, epoch: u32) -> Value {
        let tree = json!([1, "#doc", {}, [[2, "html", {}, [[3, "body", {}, [
            [10, "section", {"class": "a"}, [[11, "ul", {}, [[12, "li", {}, [[13, "#t", "one"]]]]]]],
            [20, "div", {"data-k": "v"}, [[21, "#t", "two"]]]
        ]]]]]]);
        json!([t, "kf", {"epoch": epoch, "frame": {"url": "https://a.test/", "title": "t",
            "vp": {"w": 800, "h": 600, "dpr": 1}, "scroll": [0, 0], "sheets": [], "tree": tree}}])
    }

    /// A random timeline: inserts and removals of siblings, moves, text and attribute changes,
    /// non-DOM events, and new epochs (navigation + keyframe, or navigation alone).
    fn timeline(seed: u64) -> DcastDocument {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut events = vec![kf(0, 0)];
        let mut epoch = 0u32;
        let mut dom = VirtualDom::from_frame(0, &match serde_json::from_value::<DcastEvent>(events[0].clone()).unwrap().payload {
            EventPayload::Kf(k) => k.frame,
            _ => unreachable!(),
        });
        let mut next = 100u32;
        let tags = ["li", "p", "span", "label", "section", "div"];
        let classes = ["a", "b", "secret", "a secret", ""];
        for step in 0..40u64 {
            let t = 100 * (step + 1);
            let elements: Vec<u32> = dom
                .nodes
                .iter()
                .filter_map(|(id, n)| match n {
                    VNode::Element { tag, .. } if !["#doc", "html"].contains(&tag.as_str()) => Some(*id),
                    _ => None,
                })
                .collect();
            let texts: Vec<u32> = dom.nodes.iter().filter_map(|(id, n)| matches!(n, VNode::Text { .. }).then_some(*id)).collect();
            let removable: Vec<u32> = elements.iter().copied().filter(|e| ![3u32].contains(e)).collect();
            let ev = match rng.pick(9) {
                0..=2 => {
                    // Insert 1-3 siblings, each after a random existing child (or first).
                    let p = elements[rng.pick(elements.len())];
                    let mut adds = Vec::new();
                    for _ in 0..1 + rng.pick(3) {
                        let kids = dom.nodes.get(&p).and_then(|n| n.children()).map(|c| c.to_vec()).unwrap_or_default();
                        let prev = if kids.is_empty() || rng.pick(3) == 0 { Value::Null } else { json!(kids[rng.pick(kids.len())]) };
                        let (el, tx, inner) = (next, next + 1, next + 2);
                        next += 3;
                        let tag = tags[rng.pick(tags.len())];
                        adds.push(json!({"p": p, "prev": prev, "n": [el, tag, {"class": classes[rng.pick(classes.len())]},
                            [[tx, "#t", format!("t{tx}")], [inner, "b", {}, []]]]}));
                    }
                    json!([t, "mut", {"epoch": epoch, "add": adds}])
                }
                3 if !removable.is_empty() => {
                    let id = removable[rng.pick(removable.len())];
                    json!([t, "mut", {"epoch": epoch, "rem": [id]}])
                }
                4 if !removable.is_empty() => {
                    let id = removable[rng.pick(removable.len())];
                    let p = elements[rng.pick(elements.len())];
                    if p == id || dom.ancestors_of(p).contains(&id) {
                        continue;
                    }
                    json!([t, "mut", {"epoch": epoch, "rem": [id], "add": [{"p": p, "n": subtree(&dom, id)}]}])
                }
                5 if !texts.is_empty() => json!([t, "mut", {"epoch": epoch, "txt": [[texts[rng.pick(texts.len())], format!("x{t}")]]}]),
                6 => {
                    let id = elements[rng.pick(elements.len())];
                    let (name, val) = if rng.pick(2) == 0 { ("class", json!(classes[rng.pick(classes.len())])) } else { ("data-k", if rng.pick(2) == 0 { json!("v") } else { Value::Null }) };
                    json!([t, "mut", {"epoch": epoch, "attr": [[id, name, val]]}])
                }
                7 => json!([t, "ptr", {"epoch": epoch, "k": "m", "x": 1, "y": 1}]),
                _ if step % 13 == 12 => {
                    epoch += 1;
                    let ev: DcastEvent = serde_json::from_value(json!([t, "nav", {"epoch": epoch, "url": "u", "title": "t", "kind": "load"}])).unwrap();
                    dom.apply_event(&ev);
                    events.push(serde_json::to_value(&ev).unwrap());
                    if rng.pick(2) == 0 {
                        kf(t, epoch)
                    } else {
                        continue;
                    }
                }
                _ => continue,
            };
            let ev: DcastEvent = serde_json::from_value(ev).unwrap();
            match &ev.payload {
                EventPayload::Kf(k) => dom = VirtualDom::from_frame(k.epoch, &k.frame),
                _ => dom.apply_event(&ev),
            }
            events.push(serde_json::to_value(&ev).unwrap());
        }
        serde_json::from_value(json!({
            "v": 1,
            "meta": {"createdAt": "2026-12-21T00:00:00Z", "generator": "t", "title": "t", "url": "u",
                     "viewport": {"w": 800, "h": 600, "dpr": 1}, "colorScheme": "light", "durationMs": 5000, "pages": []},
            "assets": {}, "events": events
        }))
        .unwrap()
    }

    fn subtree(dom: &VirtualDom, id: u32) -> Value {
        match dom.nodes.get(&id) {
            Some(VNode::Text { text, .. }) => json!([id, "#t", text]),
            Some(VNode::Element { tag, attrs, children, .. }) => {
                json!([id, tag, attrs, children.iter().map(|c| subtree(dom, *c)).collect::<Vec<_>>()])
            }
            _ => json!([id, "#c", ""]),
        }
    }

    struct Mark;
    impl Rewriter for Mark {
        fn element(&mut self, hit: Hit, _tag: &str, attrs: &mut BTreeMap<String, String>) -> bool {
            if hit.inside {
                attrs.insert("data-in".into(), hit.matched.to_string());
            }
            true
        }
        fn text(&mut self, hit: Hit, text: &mut String) {
            if hit.inside {
                *text = "X".into();
            }
        }
    }

    fn sets(s: &Scope) -> (Vec<Key>, Vec<Key>) {
        let Scope::Selector { matched, inside, .. } = s else { unreachable!() };
        let mut m: Vec<Key> = matched.iter().copied().collect();
        let mut i: Vec<Key> = inside.iter().copied().collect();
        m.sort();
        i.sort();
        (m, i)
    }

    /// Differential check: incremental evaluation equals full evaluation (scopes and the
    /// patched bytes) on random timelines with sibling inserts/removals, moves, text and
    /// attribute changes and epoch changes, for several selectors and ranges.
    #[test]
    fn incremental_scope_equals_full_evaluation() {
        let selectors = [".secret", "section li", "section > ul > li", "ul li.a", "[data-k=v] span", "div, .b b", "*", "li.secret b"];
        let mut checked = 0;
        for seed in 1..=200u64 {
            let doc = timeline(seed);
            for (k, sel) in selectors.iter().enumerate() {
                let range = match (seed as usize + k) % 3 {
                    0 => None,
                    1 => Some([1500, 2800]),
                    _ => Some([0, 900]),
                };
                let parsed = SelectorList::parse(sel).unwrap();
                assert_eq!(parsed.dependency(), MatchDependency::SelfAndAncestors);
                let inc = Scope::of_selector_with(&doc, parsed.clone(), range, Eval::Incremental);
                let full = Scope::of_selector_with(&doc, parsed, range, Eval::Full);
                assert_eq!(sets(&inc), sets(&full), "seed {seed} selector {sel} range {range:?}");
                let (mut a, mut b) = (doc.clone(), doc.clone());
                rewrite_timeline(&mut a, &inc, &mut Mark, range, true);
                rewrite_timeline(&mut b, &full, &mut Mark, range, true);
                assert_eq!(serde_json::to_vec(&a).unwrap(), serde_json::to_vec(&b).unwrap(), "seed {seed} {sel}");
                checked += 1;
            }
        }
        assert_eq!(checked, 1600);
    }
}
