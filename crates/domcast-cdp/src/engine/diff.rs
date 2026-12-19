//! State diff: turns two successive `.dcast` trees (keyed by stable node ids) into one `mut`
//! batch. Applied in the player's order (rem, add, txt, attr), it transforms the old tree into
//! exactly the new one, so a missed CDP event can never lose content: the next state read
//! carries the full truth.

use domcast_format::{DomNode, MutAdd, MutEvent};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};

struct Flat<'a> {
    parent: Option<u32>,
    index: usize,
    key: String,
    node: &'a DomNode,
}

/// Identity of a node's own content (not its children). A key change forces a re-add.
fn key_of(n: &DomNode) -> String {
    match n {
        DomNode::Element { tag, ns, .. } => format!("e:{tag}:{ns:?}"),
        DomNode::Text { .. } => "t".into(),
        DomNode::Comment { .. } => "c".into(),
        DomNode::Doctype { name, .. } => format!("d:{name}"),
        DomNode::ShadowRoot { mode, sheets, .. } => format!("s:{mode:?}:{sheets:?}"),
        DomNode::Frame { frame, .. } => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            serde_json::to_string(frame).unwrap_or_default().hash(&mut h);
            format!("f:{}", h.finish())
        }
    }
}

fn children(n: &DomNode) -> &[DomNode] {
    match n {
        DomNode::Element { children, .. } | DomNode::ShadowRoot { children, .. } => children,
        _ => &[],
    }
}

fn flatten<'a>(n: &'a DomNode, parent: Option<u32>, index: usize, out: &mut HashMap<u32, Flat<'a>>) {
    out.insert(
        n.id(),
        Flat {
            parent,
            index,
            key: key_of(n),
            node: n,
        },
    );
    for (i, c) in children(n).iter().enumerate() {
        flatten(c, Some(n.id()), i, out);
    }
}

/// `#s`/`#f` cannot be moved or re-attached in the player: if one is new, changed or gone,
/// its host element is re-added instead.
fn readd_hosts(prev: &HashMap<u32, Flat>, next: &HashMap<u32, Flat>) -> HashSet<u32> {
    let opaque = |n: &DomNode| matches!(n, DomNode::ShadowRoot { .. } | DomNode::Frame { .. });
    let mut hosts = HashSet::new();
    for (id, f) in next {
        if opaque(f.node) {
            let same = prev.get(id).is_some_and(|p| p.parent == f.parent && p.key == f.key);
            if !same && let Some(h) = f.parent {
                hosts.insert(h);
            }
        }
    }
    for (id, f) in prev {
        if opaque(f.node)
            && !next.contains_key(id)
            && let Some(h) = f.parent
        {
            hosts.insert(h);
        }
    }
    hosts
}

/// Indices (into `seq`) of one longest strictly increasing subsequence.
fn lis(seq: &[usize]) -> HashSet<usize> {
    let mut tails: Vec<usize> = Vec::new(); // indices into seq
    let mut prev: Vec<Option<usize>> = vec![None; seq.len()];
    for i in 0..seq.len() {
        let pos = tails.partition_point(|&t| seq[t] < seq[i]);
        prev[i] = pos.checked_sub(1).map(|p| tails[p]);
        if pos == tails.len() {
            tails.push(i);
        } else {
            tails[pos] = i;
        }
    }
    let mut out = HashSet::new();
    let mut cur = tails.last().copied();
    while let Some(i) = cur {
        out.insert(i);
        cur = prev[i];
    }
    out
}

/// Computes the `mut` that turns `prev` into `next` (both rooted at the same document id).
pub fn diff_trees(prev: &DomNode, next: &DomNode, epoch: u32) -> MutEvent {
    let mut p = HashMap::new();
    let mut n = HashMap::new();
    flatten(prev, None, 0, &mut p);
    flatten(next, None, 0, &mut n);
    let force = readd_hosts(&p, &n);

    let mut m = MutEvent {
        epoch,
        ..Default::default()
    };
    // Ids (re)added with their whole subtree; their descendants need nothing else.
    let mut added: HashSet<u32> = HashSet::new();
    let mut moved_rem: Vec<u32> = Vec::new();
    walk(next, &p, &force, &mut m, &mut added, &mut moved_rem);

    // Removals: nodes gone from `next`, topmost only (descendants go with them).
    let mut rem: Vec<u32> = p
        .iter()
        .filter(|(id, f)| {
            !n.contains_key(id) && f.parent.is_none_or(|par| n.contains_key(&par) && !added.contains(&par))
        })
        .map(|(id, _)| *id)
        .collect();
    // Moved/re-added nodes that already exist must be detached first.
    rem.extend(moved_rem);
    rem.sort_unstable();
    rem.dedup();
    m.rem = rem;
    m
}

/// Merges the diff of one subtree (`prev` and `next` share their root id) into `m`, including
/// the root's own attributes / text. Removals of all merged subtrees apply before any add, so
/// a node moving between two diffed subtrees is detached first and re-added.
pub(crate) fn diff_subtree_into(prev: &DomNode, next: &DomNode, m: &mut MutEvent) {
    let part = diff_trees(prev, next, m.epoch);
    diff_content(prev, next, m);
    m.add.extend(part.add);
    m.rem.extend(part.rem);
    m.txt.extend(part.txt);
    m.attr.extend(part.attr);
}

/// The node with `id` in a `.dcast` tree (not descending into `#f` frame documents).
pub(crate) fn find(root: &DomNode, id: u32) -> Option<&DomNode> {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.id() == id {
            return Some(n);
        }
        stack.extend(children(n));
    }
    None
}

pub(crate) fn find_mut(root: &mut DomNode, id: u32) -> Option<&mut DomNode> {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.id() == id {
            return Some(n);
        }
        if let DomNode::Element { children, .. } | DomNode::ShadowRoot { children, .. } = n {
            stack.extend(children.iter_mut());
        }
    }
    None
}

fn walk(
    node: &DomNode,
    p: &HashMap<u32, Flat>,
    force: &HashSet<u32>,
    m: &mut MutEvent,
    added: &mut HashSet<u32>,
    moved_rem: &mut Vec<u32>,
) {
    let parent_id = node.id();
    let kids = children(node);
    // Children kept in place: existed under the same parent with the same key, not forced.
    let stable: Vec<usize> = kids
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            !force.contains(&c.id())
                && p.get(&c.id()).is_some_and(|f| f.parent == Some(parent_id) && f.key == key_of(c))
        })
        .map(|(i, _)| i)
        .collect();
    let old_index: Vec<usize> = stable.iter().map(|&i| p[&kids[i].id()].index).collect();
    let keep: HashSet<usize> = lis(&old_index).into_iter().map(|k| stable[k]).collect();

    let mut last_light: Option<u32> = None;
    for (i, c) in kids.iter().enumerate() {
        let cid = c.id();
        if keep.contains(&i) {
            diff_content(p[&cid].node, c, m);
            walk(c, p, force, m, added, moved_rem);
        } else {
            // Any pre-existing node inside the (re)added subtree leaves its old place first.
            if p.contains_key(&cid) {
                moved_rem.push(cid);
            }
            collect_moved_in(c, p, moved_rem);
            m.add.push(MutAdd {
                p: parent_id,
                prev: if matches!(c, DomNode::ShadowRoot { .. } | DomNode::Frame { .. }) {
                    None
                } else {
                    last_light
                },
                n: c.clone(),
                extra: Default::default(),
            });
            added.insert(cid);
        }
        if !matches!(c, DomNode::ShadowRoot { .. } | DomNode::Frame { .. }) {
            last_light = Some(cid);
        }
    }
}

/// Pre-existing descendants of an added subtree that came from a different parent: their old
/// instance must leave its old place (those keeping their parent move with it).
fn collect_moved_in(n: &DomNode, p: &HashMap<u32, Flat>, out: &mut Vec<u32>) {
    for c in children(n) {
        if p.get(&c.id()).is_some_and(|f| f.parent != Some(n.id())) {
            out.push(c.id());
        }
        collect_moved_in(c, p, out);
    }
}

fn diff_content(old: &DomNode, new: &DomNode, m: &mut MutEvent) {
    match (old, new) {
        (DomNode::Text { text: a, .. }, DomNode::Text { id, text: b })
        | (DomNode::Comment { text: a, .. }, DomNode::Comment { id, text: b }) => {
            if a != b {
                m.txt.push((*id, b.clone()));
            }
        }
        (DomNode::Element { attrs: a, .. }, DomNode::Element { id, attrs: b, .. }) => {
            diff_attrs(*id, a, b, m);
        }
        _ => {}
    }
}

pub(crate) fn diff_attrs(id: u32, a: &BTreeMap<String, String>, b: &BTreeMap<String, String>, m: &mut MutEvent) {
    for (k, v) in b {
        if a.get(k) != Some(v) {
            m.attr.push((id, k.clone(), Some(v.clone())));
        }
    }
    for k in a.keys() {
        if !b.contains_key(k) {
            m.attr.push((id, k.clone(), None));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use domcast_format::{DcastDocument, DcastEvent, DcastMeta, EventPayload, FrameSnapshot, KfEvent, ShadowMode, Viewport, reconstruct_at};

    fn el(id: u32, tag: &str, attrs: &[(&str, &str)], children: Vec<DomNode>) -> DomNode {
        DomNode::Element {
            id,
            tag: tag.into(),
            attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            children,
            ns: None,
        }
    }
    fn t(id: u32, s: &str) -> DomNode {
        DomNode::Text { id, text: s.into() }
    }
    fn frame(tree: DomNode) -> FrameSnapshot {
        FrameSnapshot {
            sizes: Vec::new(),
            anims: Vec::new(),
            trans: Vec::new(),
            vstyle: Vec::new(),
            fonts: None,
            webfonts: Vec::new(),
            url: "https://x.test/".into(),
            title: String::new(),
            vp: Viewport { w: 800, h: 600, dpr: 1.0, extra: Default::default() },
            color_scheme: None,
            scroll: [0.0, 0.0],
            sheets: Vec::new(),
            adopted_sheets: Vec::new(),
            tree,
            inputs: Vec::new(),
            top_layer: Vec::new(),
            scrollbar: None,
            scrollbars: None,
            opaque: Vec::new(),
            extra: Default::default(),
        }
    }

    /// Applying diff(a, b) to kf(a) with domcast-format's reconstructor must yield b.
    fn roundtrip(a: DomNode, b: DomNode) -> MutEvent {
        let m = diff_trees(&a, &b, 0);
        let doc = DcastDocument {
            v: 1,
            meta: DcastMeta {
                created_at: String::new(),
                generator: String::new(),
                title: String::new(),
                url: String::new(),
                viewport: Viewport { w: 800, h: 600, dpr: 1.0, extra: Default::default() },
                color_scheme: Default::default(),
                duration_ms: 10,
                pages: Vec::new(),
                markers: Vec::new(),
                extra: Default::default(),
            },
            assets: Default::default(),
            audio: Vec::new(),
            events: vec![
                DcastEvent::new(0, EventPayload::Kf(KfEvent { epoch: 0, frame: frame(a), extra: Default::default() })),
                DcastEvent::new(5, EventPayload::Mut(m.clone())),
            ],
            annotations: Vec::new(),
            extra: Default::default(),
        };
        let got = reconstruct_at(&doc, 10).unwrap().to_frame_snapshot().tree;
        assert_eq!(serde_json::to_string(&got).unwrap(), serde_json::to_string(&b).unwrap(), "diff: {m:?}");
        m
    }

    fn doc(body: Vec<DomNode>) -> DomNode {
        el(1, "#doc", &[], vec![el(2, "html", &[], vec![el(3, "body", &[], body)])])
    }

    #[test]
    fn insert_text_attr_and_remove() {
        let a = doc(vec![el(10, "p", &[("class", "a")], vec![t(11, "hi")]), el(12, "div", &[], vec![])]);
        let b = doc(vec![
            el(13, "h1", &[], vec![t(14, "new")]),
            el(10, "p", &[("id", "x")], vec![t(11, "hello")]),
        ]);
        let m = roundtrip(a, b);
        assert_eq!(m.rem, vec![12]);
        assert_eq!(m.add.len(), 1, "only the new subtree is added: {m:?}");
        assert_eq!(m.txt, vec![(11, "hello".to_string())]);
    }

    #[test]
    fn moves_only_what_moved() {
        let kids = |order: &[u32]| order.iter().map(|&i| el(i, "li", &[], vec![t(i + 100, "x")])).collect();
        let a = doc(vec![el(20, "ul", &[], kids(&[30, 31, 32, 33, 34]))]);
        let b = doc(vec![el(20, "ul", &[], kids(&[31, 32, 33, 34, 30]))]);
        let m = roundtrip(a, b);
        assert_eq!(m.add.len(), 1);
        assert_eq!(m.add[0].n.id(), 30);
        assert_eq!(m.rem, vec![30]);
    }

    #[test]
    fn shadow_root_change_readds_host() {
        let sr = |txt: &str, sheets: Vec<u32>| DomNode::ShadowRoot { id: 40, mode: ShadowMode::Closed, sheets, children: vec![t(41, txt)] };
        let a = doc(vec![el(42, "x-card", &[], vec![sr("in", vec![])])]);
        let b = doc(vec![el(42, "x-card", &[], vec![sr("in", vec![7])])]);
        let m = roundtrip(a, b);
        assert_eq!(m.add[0].n.id(), 42, "{m:?}");
        // Plain shadow content edits stay fine-grained.
        let c = doc(vec![el(42, "x-card", &[], vec![sr("changed", vec![7])])]);
        let b2 = doc(vec![el(42, "x-card", &[], vec![sr("in", vec![7])])]);
        let m = roundtrip(b2, c);
        assert!(m.add.is_empty() && m.txt == vec![(41, "changed".to_string())]);
    }

    #[test]
    fn node_moved_into_new_subtree() {
        let a = doc(vec![el(10, "p", &[], vec![t(11, "x")]), el(12, "span", &[], vec![])]);
        let b = doc(vec![el(13, "section", &[], vec![el(12, "span", &[], vec![])]), el(10, "p", &[], vec![t(11, "x")])]);
        roundtrip(a, b);
    }

    #[test]
    fn identical_trees_produce_empty_diff() {
        let a = doc(vec![el(10, "p", &[], vec![t(11, "x")])]);
        assert!(diff_trees(&a, &a.clone(), 0).is_empty());
    }
}
