//! `patch`'s `insert` op: new nodes in a finished recording.
//!
//! # Principle
//!
//! **After every state change, each matched element has its fragment in place.** It means what
//! `document.querySelectorAll(selector)` + `insertAdjacentHTML(position, html)` would mean if it
//! held at every moment. Which elements match is the [`Scope`] every selector op uses. An
//! element's fragment is parsed once and keeps its node ids for the element's life. After each
//! keyframe and mutation the state is checked: a fragment that is missing, displaced (the page
//! put something in between) or orphaned (its element went) is added, moved or removed by that
//! same event. A time range only changes what the state should be: its two ends are moments of
//! their own, at which the fragments come and go.

use crate::rewrite::{Key, Scope, in_range, is_empty};
use domcast_format::{
    DcastDocument, DcastError, DcastEvent, DomNode, EventPayload, MutAdd, MutEvent, Namespace, Result, SelectorList, VNode,
    VirtualDom, sanitize_node, verify_node_invariants,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Where a fragment goes, relative to the matched element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Position {
    Before,
    Prepend,
    Append,
    After,
}

/// Applies the op; returns the number of elements the selector matched.
pub(crate) fn insert_html(doc: &mut DcastDocument, selector: &str, position: Position, html: &str, range: Option<[u64; 2]>) -> Result<usize> {
    let selector = SelectorList::parse(selector)?;
    if let Some([from, to]) = range {
        add_moment(doc, from);
        add_moment(doc, to.saturating_add(1));
    }
    let scope = Scope::of_selector(doc, selector, range);
    let Scope::Selector { matched, .. } = &scope else { unreachable!("of_selector gives a selector scope") };

    let mut last_id = last_id(doc);
    let mut events = std::mem::take(&mut doc.events);
    let mut fragments: BTreeMap<Key, Vec<DomNode>> = BTreeMap::new();
    let mut dom: Option<VirtualDom> = None;
    let mut anchors: Vec<Key> = matched.iter().copied().collect();
    anchors.sort_unstable();
    for ev in &mut events {
        match &ev.payload {
            EventPayload::Kf(kf) => dom = Some(VirtualDom::from_frame(kf.epoch, &kf.frame)),
            EventPayload::Mut(_) => {
                if let Some(d) = &mut dom {
                    d.apply_event(ev);
                }
            }
            _ => continue,
        }
        let Some(dom) = &mut dom else { continue };
        let epoch = dom.epoch;
        let mut fix = MutEvent { epoch, ..Default::default() };
        for key in anchors.iter().filter(|k| k.0 == epoch) {
            let place = if in_range(ev.t, range) { Place::of(dom, key.1, position) } else { None };
            if let (Some(place), false) = (&place, fragments.contains_key(key)) {
                let (tag, ns) = place.context(dom);
                fragments.insert(*key, parse(doc, html, tag, ns, &mut last_id)?);
            }
            let Some(fragment) = fragments.get(key) else { continue };
            let one = put(dom, fragment, place);
            dom.apply_event(&DcastEvent::new(ev.t, EventPayload::Mut(one.clone())));
            fix.rem.extend(one.rem);
            fix.add.extend(one.add);
        }
        if fix.is_empty() {
            continue;
        }
        match &mut ev.payload {
            EventPayload::Kf(kf) => kf.frame.tree = dom.to_frame_snapshot().tree,
            EventPayload::Mut(m) => {
                m.rem.extend(fix.rem);
                m.add.extend(fix.add);
            }
            _ => {}
        }
    }
    events.retain(|ev| !is_empty(ev));
    doc.events = events;
    Ok(scope.matched_count())
}

/// The spot of an element's fragment: child `at` of `parent`, not counting the fragment itself.
struct Place {
    parent: u32,
    position: Position,
    anchor: u32,
}

impl Place {
    /// `None` when there is none: the element is not in the page now, or it is the root element,
    /// which has no siblings.
    fn of(dom: &VirtualDom, anchor: u32, position: Position) -> Option<Self> {
        if !is_attached(dom, anchor) {
            return None;
        }
        let parent = match position {
            Position::Prepend | Position::Append => anchor,
            Position::Before | Position::After => dom.nodes[&anchor].parent().filter(|p| *p != dom.root_id)?,
        };
        Some(Place { parent, position, anchor })
    }

    /// Where among `siblings` (the parent's children without the fragment).
    fn index(&self, siblings: &[u32]) -> usize {
        let anchor = || siblings.iter().position(|c| *c == self.anchor).expect("the element is attached");
        match self.position {
            Position::Prepend => 0,
            Position::Append => siblings.len(),
            Position::Before => anchor(),
            Position::After => anchor() + 1,
        }
    }

    /// The element the HTML is parsed for: the parent (as the HTML standard has it, `<body>` for
    /// `<html>` and for a shadow root).
    fn context<'a>(&self, dom: &'a VirtualDom) -> (&'a str, Option<Namespace>) {
        match &dom.nodes[&self.parent] {
            VNode::Element { tag, ns, .. } if tag != "html" => (tag, *ns),
            _ => ("body", None),
        }
    }
}

/// The change that brings `fragment` to `place` (`None`: out of the page); empty if it is there.
fn put(dom: &VirtualDom, fragment: &[DomNode], place: Option<Place>) -> MutEvent {
    let roots: Vec<u32> = fragment.iter().map(DomNode::id).collect();
    let mut change = MutEvent { epoch: dom.epoch, ..Default::default() };
    let mut add = Vec::new();
    if let Some(place) = place {
        let children = dom.nodes[&place.parent].children().unwrap_or_default();
        let siblings: Vec<u32> = children.iter().copied().filter(|c| !roots.contains(c)).collect();
        let at = place.index(&siblings);
        if children.get(at..at + roots.len()) == Some(&roots) {
            return change;
        }
        let mut prev = at.checked_sub(1).map(|i| siblings[i]);
        for n in fragment {
            add.push(MutAdd { p: place.parent, prev, n: n.clone(), extra: Default::default() });
            prev = Some(n.id());
        }
    }
    // A move is `rem` + `add`.
    change.rem = roots.into_iter().filter(|r| dom.nodes.contains_key(r)).collect();
    change.add = add;
    change
}

/// Whether `id` is in the page: each parent up to the root lists it.
fn is_attached(dom: &VirtualDom, mut id: u32) -> bool {
    while id != dom.root_id {
        let Some(parent) = dom.nodes.get(&id).and_then(VNode::parent) else { return false };
        if !dom.nodes.get(&parent).and_then(VNode::children).is_some_and(|c| c.contains(&id)) {
            return false;
        }
        id = parent;
    }
    true
}

/// The nodes of `html`, held to the rules of every recorded node: scripts and event handlers go,
/// and what it shows must be in the file (`data:` URLs), as a replay fetches nothing.
fn parse(doc: &DcastDocument, html: &str, tag: &str, ns: Option<Namespace>, last_id: &mut u32) -> Result<Vec<DomNode>> {
    let nodes = parse_html(html, tag, ns, last_id)?;
    let nodes: Vec<DomNode> = nodes.into_iter().filter_map(|n| sanitize_node(n, &mut Default::default())).collect();
    let mut violations = Vec::new();
    nodes.iter().for_each(|n| verify_node_invariants(doc, n, 0, &mut violations));
    match violations.first() {
        Some(v) => Err(DcastError::InvalidInsert(format!("{} (inline it as a data: URL)", v.message))),
        None => Ok(nodes),
    }
}

#[cfg(feature = "html")]
fn parse_html(html: &str, tag: &str, ns: Option<Namespace>, last_id: &mut u32) -> Result<Vec<DomNode>> {
    Ok(crate::html::parse_fragment(html, tag, ns, last_id))
}

#[cfg(not(feature = "html"))]
fn parse_html(_: &str, _: &str, _: Option<Namespace>, _: &mut u32) -> Result<Vec<DomNode>> {
    Err(DcastError::InvalidInsert("this build has no HTML parser; use the domcast CLI".into()))
}

/// A mutation at `t` for the change of the range to go in (dropped if nothing changes then).
fn add_moment(doc: &mut DcastDocument, t: u64) {
    let at = doc.events.partition_point(|e| e.t < t);
    let epoch = doc.events[..at].iter().rev().find_map(|e| match &e.payload {
        EventPayload::Kf(kf) => Some(kf.epoch),
        _ => None,
    });
    if let Some(epoch) = epoch.filter(|_| t <= doc.computed_duration_ms()) {
        doc.events.insert(at, DcastEvent::new(t, EventPayload::Mut(MutEvent { epoch, ..Default::default() })));
    }
}

/// The largest node id the recording names, in a tree or not (a pointer event may still name a
/// node that `remove` took out).
fn last_id(doc: &DcastDocument) -> u32 {
    fn of_tree(n: &DomNode) -> u32 {
        let below = match n {
            DomNode::Frame { frame, .. } => of_tree(&frame.tree),
            _ => n.children().unwrap_or_default().iter().map(of_tree).max().unwrap_or(0),
        };
        n.id().max(below)
    }
    let of_event = |ev: &DcastEvent| match &ev.payload {
        EventPayload::Kf(kf) => of_tree(&kf.frame.tree),
        EventPayload::Mut(m) => m.add.iter().map(|a| of_tree(&a.n).max(a.p).max(a.prev.unwrap_or(0))).chain(m.rem.iter().copied()).max().unwrap_or(0),
        EventPayload::Ptr(p) => p.hover.iter().flatten().copied().chain(p.id).chain(p.focus).max().unwrap_or(0),
        EventPayload::Inp(i) => i.id,
        EventPayload::Scr(s) => s.id,
        EventPayload::Sel(s) => s.a_id.max(s.f_id),
        EventPayload::Mark(m) => m.id.unwrap_or(0),
        _ => 0,
    };
    doc.events.iter().map(of_event).max().unwrap_or(0)
}
