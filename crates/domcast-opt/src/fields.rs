//! Which nodes are one field over time.
//!
//! A text rule redacts a *field* at every moment if it matches at any moment, so it has to know
//! what a field is when the page swaps nodes: `el.textContent = v` makes a new text node on
//! every key, `el.innerHTML = …` new elements too. [`Ids`] replays the structure and joins the
//! node ids that are one place of the page, by one rule: **what a read puts where it took
//! something of the same kind away is the same field.**
//!
//! Children of one parent, before and after a read, are lined up by the nodes that stayed (the
//! same id, or new nodes that say exactly the same). Between two of those, removed and added
//! nodes of one kind (text, or one tag) are joined in order, and joined elements are lined up
//! inside in turn. Text also belongs to its element when it is gone for a while: a text node
//! that appears where the element last lost one (between the same element children) joins it.
//! Rows added to or taken from a list next to rows that stay are not joined to anything.

use crate::rewrite::Key;
use domcast_format::{DcastEvent, DomNode, EventPayload, VNode, VirtualDom};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Kind {
    Text,
    Comment,
    Element(String),
    /// Shadow roots and iframe documents (one per host).
    Root,
    Other,
}

/// A node as it is lined up: its content as a hash, and its children if they can have changed.
struct Node {
    key: Key,
    kind: Kind,
    blank: bool,
    content: u64,
    kids: Option<Vec<Node>>,
}

impl Node {
    fn new(key: Key, kind: Kind, own: impl Hash, blank: bool, kids: Vec<Node>) -> Self {
        let mut h = DefaultHasher::new();
        (&kind, own).hash(&mut h);
        kids.iter().for_each(|k| k.content.hash(&mut h));
        Node { key, kind, blank, content: h.finish(), kids: Some(kids) }
    }

    fn of_tree(n: &DomNode, epoch: u32) -> Self {
        let key = (epoch, n.id());
        let all = |c: &[DomNode]| c.iter().map(|c| Node::of_tree(c, epoch)).collect();
        match n {
            DomNode::Text { text, .. } => Node::new(key, Kind::Text, text, text.trim().is_empty(), Vec::new()),
            DomNode::Comment { text, .. } => Node::new(key, Kind::Comment, text, false, Vec::new()),
            DomNode::Element { tag, attrs, children, .. } => Node::new(key, Kind::Element(tag.clone()), attrs, false, all(children)),
            DomNode::ShadowRoot { children, .. } => Node::new(key, Kind::Root, (), false, all(children)),
            DomNode::Frame { frame, .. } => Node::new(key, Kind::Root, (), false, vec![Node::of_tree(&frame.tree, epoch)]),
            DomNode::Doctype { .. } => Node::new(key, Kind::Other, (), false, Vec::new()),
        }
    }

    fn of_state(d: &VirtualDom, id: u32) -> Option<Self> {
        let key = (d.epoch, id);
        let all = |c: &[u32]| c.iter().filter_map(|c| Node::of_state(d, *c)).collect();
        Some(match d.nodes.get(&id)? {
            VNode::Text { text, .. } => Node::new(key, Kind::Text, text, text.trim().is_empty(), Vec::new()),
            VNode::Comment { text, .. } => Node::new(key, Kind::Comment, text, false, Vec::new()),
            VNode::Element { tag, attrs, children, .. } => Node::new(key, Kind::Element(tag.clone()), attrs, false, all(children)),
            VNode::ShadowRoot { children, .. } => Node::new(key, Kind::Root, (), false, all(children)),
            VNode::Frame { frame, .. } => Node::new(key, Kind::Root, (), false, vec![Node::of_tree(&frame.tree, d.epoch)]),
            VNode::Doctype { .. } => Node::new(key, Kind::Other, (), false, Vec::new()),
        })
    }

    /// A child that stays as it is in this read: only its place matters.
    fn staying(d: &VirtualDom, id: u32) -> Option<Self> {
        let kind = match d.nodes.get(&id)? {
            VNode::Text { .. } => Kind::Text,
            VNode::Comment { .. } => Kind::Comment,
            VNode::Element { tag, .. } => Kind::Element(tag.clone()),
            VNode::ShadowRoot { .. } | VNode::Frame { .. } => Kind::Root,
            VNode::Doctype { .. } => Kind::Other,
        };
        Some(Node { key: (d.epoch, id), kind, blank: false, content: 0, kids: None })
    }
}

/// The last text an element lost and nothing replaced yet.
struct Vacant {
    parent: Key,
    after: Option<Key>,
    text: Key,
}

/// Called with text nodes that stand side by side.
pub(crate) type RunVisitor<'a> = dyn FnMut(&[(Key, &str)]) + 'a;

/// The node ids that are one field, from the events seen so far.
#[derive(Default)]
pub(crate) struct Ids {
    dom: Option<VirtualDom>,
    /// Union-find: a later node points to the earlier one whose place it took.
    same: HashMap<Key, Key>,
    vacant: Vec<Vacant>,
    /// Parents whose text children the last event changed.
    touched: Vec<u32>,
    joined: bool,
}

impl Ids {
    /// The identity of the field `key` is (part of).
    pub(crate) fn of(&self, key: Key) -> Key {
        let mut k = key;
        while let Some(&up) = self.same.get(&k) {
            k = up;
        }
        k
    }

    /// Whether the last event joined nodes (identities taken before it may have changed).
    pub(crate) fn joined(&self) -> bool {
        self.joined
    }

    /// Replays one event.
    pub(crate) fn observe(&mut self, ev: &DcastEvent) {
        self.joined = false;
        self.touched.clear();
        match &ev.payload {
            EventPayload::Kf(kf) => {
                let new = VirtualDom::from_frame(kf.epoch, &kf.frame);
                if let Some(old) = self.dom.take().filter(|d| d.epoch == new.epoch)
                    && let (Some(a), Some(b)) = (Node::of_state(&old, old.root_id), Node::of_state(&new, new.root_id))
                {
                    self.pair(&a, &b);
                } else {
                    self.vacant.clear();
                }
                self.dom = Some(new);
            }
            EventPayload::Mut(m) => {
                let Some(mut d) = self.dom.take() else { return };
                if m.epoch == d.epoch {
                    self.mutation(&mut d, ev, m);
                }
                self.dom = Some(d);
            }
            _ => {}
        }
    }

    fn mutation(&mut self, d: &mut VirtualDom, ev: &DcastEvent, m: &domcast_format::MutEvent) {
        let kids = |d: &VirtualDom, p: u32| d.nodes.get(&p).and_then(|n| n.children()).map(<[u32]>::to_vec).unwrap_or_default();
        let parent = |d: &VirtualDom, id: u32| d.nodes.get(&id).and_then(VNode::parent);
        let added: HashSet<u32> = m.add.iter().map(|a| a.n.id()).collect();
        // Everything that leaves its place, and the parents that lose or get a child.
        let leaving: HashSet<u32> = m.rem.iter().copied().chain(added.iter().copied()).filter(|id| d.nodes.contains_key(id)).collect();
        let mut parents: Vec<u32> = leaving.iter().filter_map(|id| parent(d, *id)).chain(m.add.iter().map(|a| a.p)).collect();
        parents.sort_unstable();
        parents.dedup();
        let old: Vec<Vec<Node>> = parents
            .iter()
            .map(|p| kids(d, *p).into_iter().filter_map(|c| if leaving.contains(&c) { Node::of_state(d, c) } else { Node::staying(d, c) }).collect())
            .collect();
        self.touched = parents.clone();
        self.touched.extend(m.txt.iter().filter_map(|(id, _)| parent(d, *id)));
        d.apply_event(ev);
        let mut moved: HashMap<u32, Node> = HashMap::new();
        for (p, old) in parents.into_iter().zip(old) {
            let new_ids = kids(d, p);
            let new: Vec<Node> =
                new_ids.iter().filter_map(|c| if added.contains(c) { Node::of_state(d, *c) } else { Node::staying(d, *c) }).collect();
            // A node that left for another parent took its identity along: nothing replaces it here.
            let (old, gone_elsewhere): (Vec<Node>, Vec<Node>) =
                old.into_iter().partition(|n| new_ids.contains(&n.key.1) || !d.nodes.contains_key(&n.key.1));
            moved.extend(gone_elsewhere.into_iter().map(|n| (n.key.1, n)));
            let new: Vec<Node> = new
                .into_iter()
                .filter(|n| !leaving.contains(&n.key.1) || old.iter().any(|o| o.key == n.key))
                .collect();
            if d.nodes.contains_key(&p) {
                self.line_up((d.epoch, p), &old, &new);
            }
        }
        for (id, was) in moved {
            if let Some(now) = Node::of_state(d, id) {
                self.pair(&was, &now);
            }
        }
    }

    fn join(&mut self, old: Key, new: Key) {
        let (a, b) = (self.of(old), self.of(new));
        if a != b {
            self.same.insert(b, a);
            self.joined = true;
        }
    }

    /// `old` and `new` are one place.
    fn pair(&mut self, old: &Node, new: &Node) {
        self.join(old.key, new.key);
        if let (Some(a), Some(b)) = (&old.kids, &new.kids) {
            self.line_up(new.key, a, b);
        }
    }

    fn line_up(&mut self, parent: Key, old: &[Node], new: &[Node]) {
        let at: HashMap<Key, usize> = old.iter().enumerate().map(|(i, n)| (n.key, i)).collect();
        let (mut i0, mut j0) = (0, 0);
        for (j, n) in new.iter().enumerate() {
            if let Some(&i) = at.get(&n.key).filter(|&&i| i >= i0) {
                self.gap(parent, old, new, i0..i, j0..j);
                self.pair(&old[i], n);
                (i0, j0) = (i + 1, j + 1);
            }
        }
        self.gap(parent, old, new, i0..old.len(), j0..new.len());
    }

    /// Between two nodes that stayed: new nodes that say what a removed one said are that one.
    fn gap(&mut self, parent: Key, old: &[Node], new: &[Node], i: std::ops::Range<usize>, j: std::ops::Range<usize>) {
        let mut said: HashMap<u64, Vec<usize>> = HashMap::new();
        for k in i.clone().rev() {
            said.entry(old[k].content).or_default().push(k);
        }
        let (mut i0, mut j0) = (i.start, j.start);
        for k in j.clone() {
            let Some(at) = said.get_mut(&new[k].content) else { continue };
            while at.last().is_some_and(|&a| a < i0) {
                at.pop();
            }
            if let Some(a) = at.pop() {
                self.changed(parent, old, new, i0..a, j0..k);
                self.pair(&old[a], &new[k]);
                (i0, j0) = (a + 1, k + 1);
            }
        }
        self.changed(parent, old, new, i0..i.end, j0..j.end);
    }

    /// What was really taken away and put in between two nodes that stayed.
    fn changed(&mut self, parent: Key, old: &[Node], new: &[Node], i: std::ops::Range<usize>, j: std::ops::Range<usize>) {
        let mut kinds: Vec<&Kind> = Vec::new();
        for n in old[i.clone()].iter().chain(&new[j.clone()]) {
            if !kinds.contains(&&n.kind) {
                kinds.push(&n.kind);
            }
        }
        // Elements first: text is placed by the elements around it.
        kinds.sort_by_key(|k| **k == Kind::Text);
        for kind in kinds {
            let was: Vec<usize> = i.clone().filter(|&k| old[k].kind == *kind).collect();
            let now: Vec<usize> = j.clone().filter(|&k| new[k].kind == *kind).collect();
            if let (Some(a), Some(b)) = (was.len().checked_sub(1), now.len().checked_sub(1)) {
                // In order; when the counts differ, the last one stands for the rest.
                for k in 0..=a.max(b) {
                    self.pair(&old[was[k.min(a)]], &new[now[k.min(b)]]);
                }
            } else if *kind == Kind::Text {
                for k in was.into_iter().filter(|&k| !old[k].blank) {
                    let (parent, after) = (self.of(parent), self.element_before(old, k));
                    self.vacant.retain(|v| (v.parent, v.after) != (parent, after));
                    self.vacant.push(Vacant { parent, after, text: old[k].key });
                }
                for k in now {
                    let (parent, after) = (self.of(parent), self.element_before(new, k));
                    let last = self.vacant.iter().rev().find(|v| self.of(v.parent) == parent && v.after.map(|a| self.of(a)) == after);
                    if let Some(text) = last.map(|v| v.text) {
                        self.join(text, new[k].key);
                    }
                }
            }
        }
    }

    fn element_before(&self, list: &[Node], k: usize) -> Option<Key> {
        list[..k].iter().rev().find(|n| matches!(n.kind, Kind::Element(_))).map(|n| self.of(n.key))
    }

    /// Calls `f` with the text nodes the last event `ev` left side by side (nothing but comments
    /// between them): the page shows them as one text.
    pub(crate) fn runs(&self, ev: &DcastEvent, f: &mut RunVisitor) {
        let Some(d) = &self.dom else { return };
        match &ev.payload {
            EventPayload::Kf(kf) => tree_runs(&kf.frame.tree, kf.epoch, f),
            EventPayload::Mut(m) if m.epoch == d.epoch => {
                m.add.iter().for_each(|a| tree_runs(&a.n, m.epoch, f));
                for p in &self.touched {
                    let kids = d.nodes.get(p).and_then(|n| n.children()).unwrap_or_default();
                    runs(kids.iter().filter_map(|c| match d.nodes.get(c)? {
                        VNode::Text { text, .. } => Some(Some(((d.epoch, *c), text.as_str()))),
                        VNode::Comment { .. } => None,
                        _ => Some(None),
                    }), f);
                }
            }
            _ => {}
        }
    }
}

fn runs<'a>(kids: impl Iterator<Item = Option<(Key, &'a str)>>, f: &mut RunVisitor) {
    let mut run: Vec<(Key, &str)> = Vec::new();
    for k in kids.chain([None]) {
        match k {
            Some(t) => run.push(t),
            None => {
                if run.len() > 1 {
                    f(&run);
                }
                run.clear();
            }
        }
    }
}

fn tree_runs(n: &DomNode, epoch: u32, f: &mut RunVisitor) {
    if let DomNode::Frame { frame, .. } = n {
        return tree_runs(&frame.tree, epoch, f);
    }
    let kids = n.children().unwrap_or_default();
    runs(kids.iter().filter_map(|c| match c {
        DomNode::Text { id, text } => Some(Some(((epoch, *id), text.as_str()))),
        DomNode::Comment { .. } => None,
        _ => Some(None),
    }), f);
    kids.iter().for_each(|c| tree_runs(c, epoch, f));
}
