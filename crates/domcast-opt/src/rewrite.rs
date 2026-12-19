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
//! selector is evaluated on each such snapshot as it stands.

use domcast_format::{
    DcastDocument, DomNode, ElementView, EventPayload, FrameSnapshot, InputState, PtrEvent,
    SelectorList, VNode, VirtualDom,
};
use std::collections::{BTreeMap, HashMap, HashSet};

/// A node identity: (navigation epoch, node id).
pub(crate) type Key = (u32, u32);

/// Epoch used for nodes of iframe snapshots, whose ids are local to the snapshot.
const FRAME_EPOCH: u32 = u32::MAX;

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
        let mut matched = HashSet::new();
        let mut inside = HashSet::new();
        let mut dom: Option<VirtualDom> = None;
        for ev in &doc.events {
            match &ev.payload {
                EventPayload::Kf(kf) => dom = Some(VirtualDom::from_frame(kf.epoch, &kf.frame)),
                _ => {
                    if let Some(d) = dom.as_mut() {
                        d.apply_event(ev);
                    }
                }
            }
            if matches!(ev.payload, EventPayload::Kf(_) | EventPayload::Mut(_))
                && in_range(ev.t, range)
                && let Some(d) = &dom
            {
                collect_state(d, &sel, &mut matched, &mut inside);
            }
        }
        Scope::Selector { sel, matched, inside }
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

fn collect_state(d: &VirtualDom, sel: &SelectorList, matched: &mut HashSet<Key>, inside: &mut HashSet<Key>) {
    let mut ancestors: Vec<u32> = Vec::new();
    walk_state(d, d.root_id, sel, &mut ancestors, false, matched, inside);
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
}

/// An op, applied to every representation of the nodes in its scope.
pub(crate) trait Rewriter {
    /// An element in a keyframe tree or an added subtree. Return false to drop it with its subtree.
    fn element(&mut self, _hit: Hit, _tag: &str, _attrs: &mut BTreeMap<String, String>) -> bool {
        true
    }
    /// A text node's content (in a tree, or a text change).
    fn text(&mut self, _hit: Hit, _text: &mut String) {}
    /// An attribute change (`None` = removed).
    fn attr_change(&mut self, _hit: Hit, _name: &str, _val: &mut Option<String>) {}
    /// A form value (keyframe input state or `inp` event).
    fn input_value(&mut self, _hit: Hit, _val: &mut Option<String>) {}
    /// A pointer event aimed at a node in scope (labels and locators describe its content).
    fn pointer(&mut self, _ptr: &mut PtrEvent) {}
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
    // Nodes dropped from the patched stream (removed elements and everything under them).
    let mut gone: HashSet<Key> = HashSet::new();
    let mut orig: Option<VirtualDom> = None;
    for ev in &mut doc.events {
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
        match &mut ev.payload {
            EventPayload::Kf(kf) => {
                let e = kf.epoch;
                gone.retain(|k| k.0 != e);
                rewrite_tree(&mut kf.frame.tree, e, scope, rw, &mut gone);
                rewrite_inputs(&mut kf.frame.inputs, e, scope, rw, &gone);
                kf.frame.top_layer.retain(|t| !gone.contains(&(e, t.id)));
            }
            EventPayload::Mut(m) => {
                let e = m.epoch;
                m.rem.retain(|id| !gone.contains(&(e, *id)));
                let batch: HashMap<u32, usize> =
                    m.add.iter().enumerate().map(|(i, a)| (a.n.id(), i)).collect();
                let adds = std::mem::take(&mut m.add);
                for (i, mut add) in adds.into_iter().enumerate() {
                    if gone.contains(&(e, add.p)) {
                        mark_gone(&add.n, e, &mut gone);
                        continue;
                    }
                    if !rewrite_tree(&mut add.n, e, scope, rw, &mut gone) {
                        continue;
                    }
                    if let Some(prev) = add.prev
                        && gone.contains(&(e, prev))
                    {
                        add.prev = relink_prev(orig.as_ref(), e, add.p, add.n.id(), i, &batch, &gone);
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
                    rw.attr_change(hit(scope, (e, *id)), name, val);
                    true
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
            EventPayload::Ptr(ptr) => {
                if let Some(id) = ptr.id
                    && scope.inside((ptr.epoch, id))
                {
                    rw.pointer(ptr);
                }
            }
            _ => {}
        }
    }
    doc.events.retain(|ev| match &ev.payload {
        EventPayload::Mut(m) => !m.is_empty(),
        EventPayload::Inp(inp) => inp.val.is_some() || inp.chk.is_some() || inp.sel.is_some(),
        _ => true,
    });
}

fn hit(scope: &Scope, key: Key) -> Hit {
    Hit { matched: scope.matched(key), inside: scope.inside(key) }
}

/// Rewrites one tree in place; false if its root is dropped.
fn rewrite_tree(node: &mut DomNode, epoch: u32, scope: &Scope, rw: &mut dyn Rewriter, gone: &mut HashSet<Key>) -> bool {
    let key = (epoch, node.id());
    let h = hit(scope, key);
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
            children.retain_mut(|c| rewrite_tree(c, epoch, scope, rw, gone));
            true
        }
        DomNode::ShadowRoot { children, .. } => {
            gone.remove(&key);
            children.retain_mut(|c| rewrite_tree(c, epoch, scope, rw, gone));
            true
        }
        DomNode::Frame { frame, .. } => {
            gone.remove(&key);
            let local = scope.for_frame(frame);
            let mut local_gone = HashSet::new();
            rewrite_tree(&mut frame.tree, FRAME_EPOCH, &local, rw, &mut local_gone);
            rewrite_inputs(&mut frame.inputs, FRAME_EPOCH, &local, rw, &local_gone);
            frame.top_layer.retain(|t| !local_gone.contains(&(FRAME_EPOCH, t.id)));
            true
        }
        _ => {
            gone.remove(&key);
            true
        }
    }
}

fn rewrite_inputs(inputs: &mut Vec<InputState>, epoch: u32, scope: &Scope, rw: &mut dyn Rewriter, gone: &HashSet<Key>) {
    inputs.retain_mut(|inp| {
        let k = (epoch, inp.id);
        if gone.contains(&k) {
            return false;
        }
        rw.input_value(hit(scope, k), &mut inp.val);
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
