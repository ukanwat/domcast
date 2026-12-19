//! The format's DOM depth limit (SCHEMA.md §1, "Decode limits"). Script can build a DOM of any
//! depth; a file holds at most [`MAX_DOM_DEPTH`] levels, so every reader's tree walks fit their
//! stack (WebAssembly's included). Writers clip deeper nodes with [`DepthClamp`] (the recording
//! keeps the rest), and readers ignore anything that would land deeper.

use crate::schema::{DcastEvent, DomNode, EventPayload};
use std::collections::HashMap;

/// Deepest level a node may sit at: a keyframe tree's root is level 1, and each child (and a
/// frame's tree, below its frame node) one level more.
pub const MAX_DOM_DEPTH: usize = 1024;
/// Marks an element whose children were left out because they were deeper than
/// [`MAX_DOM_DEPTH`] (value empty). `verify` reports these as a warning.
pub const CLIPPED_ATTR: &str = "data-dc-clipped";

/// Leaves out every node below `node` deeper than [`MAX_DOM_DEPTH`], `node` itself sitting at
/// `depth`. A node at the limit keeps no children (a frame there is left out whole) and an
/// element so cut is marked with [`CLIPPED_ATTR`]. Calls `kept(id, depth)` for every node
/// kept, and returns how many nodes were cut. One pass, no recursion.
pub fn clip_tree(node: &mut DomNode, depth: usize, kept: &mut impl FnMut(u32, usize)) -> usize {
    let mut cut = 0;
    let mut todo = vec![(node, depth)];
    while let Some((n, d)) = todo.pop() {
        kept(n.id(), d);
        match n {
            DomNode::Element { attrs, children, .. } => {
                let before = children.len();
                if d >= MAX_DOM_DEPTH {
                    children.clear();
                } else if d + 1 == MAX_DOM_DEPTH {
                    children.retain(|c| !matches!(c, DomNode::Frame { .. }));
                }
                if children.len() < before {
                    attrs.insert(CLIPPED_ATTR.into(), String::new());
                    cut += 1;
                }
                todo.extend(children.iter_mut().map(|c| (c, d + 1)));
            }
            DomNode::ShadowRoot { children, .. } => {
                if d >= MAX_DOM_DEPTH && !children.is_empty() {
                    children.clear();
                    cut += 1;
                }
                todo.extend(children.iter_mut().map(|c| (c, d + 1)));
            }
            DomNode::Frame { frame, .. } => todo.push((&mut frame.tree, d + 1)),
            _ => {}
        }
    }
    cut
}

/// Levels in `node`'s subtree (1 for a leaf), counting frame trees. One pass, no recursion.
pub fn tree_height(node: &DomNode) -> usize {
    let mut max = 0;
    let mut todo = vec![(node, 1)];
    while let Some((n, h)) = todo.pop() {
        max = max.max(h);
        match n {
            DomNode::Element { children, .. } | DomNode::ShadowRoot { children, .. } => {
                todo.extend(children.iter().map(|c| (c, h + 1)));
            }
            DomNode::Frame { frame, .. } => todo.push((&frame.tree, h + 1)),
            _ => {}
        }
    }
    max
}

/// Clips a recording's events as they are written, keeping the depth of every node in the
/// file: keyframe trees from level 1, a mutation's added subtree below its parent. An add under
/// a parent at the limit is left out and the parent marked; an add under a parent the file
/// doesn't have (one below a clipped node) is left out too. A node such an add would move
/// leaves the file (`rem`), as it left the page's recorded part.
#[derive(Debug, Default)]
pub struct DepthClamp {
    epoch: Option<u32>,
    depth: HashMap<u32, usize>,
}

impl DepthClamp {
    /// Clips `ev` in place; returns how many nodes were cut.
    pub fn event(&mut self, ev: &mut DcastEvent) -> usize {
        let depth = &mut self.depth;
        match &mut ev.payload {
            EventPayload::Kf(kf) => {
                self.epoch = Some(kf.epoch);
                depth.clear();
                clip_tree(&mut kf.frame.tree, 1, &mut |id, d| {
                    depth.insert(id, d);
                })
            }
            EventPayload::Mut(m) if self.epoch == Some(m.epoch) => {
                let mut cut = 0;
                let (mut full, mut gone) = (Vec::new(), Vec::new());
                m.add.retain_mut(|a| {
                    let base = depth.get(&a.p).copied();
                    if base.is_none_or(|b| b >= MAX_DOM_DEPTH) {
                        if base.is_some() {
                            full.push(a.p);
                        }
                        if depth.remove(&a.n.id()).is_some() {
                            gone.push(a.n.id());
                        }
                        cut += 1;
                        return false;
                    }
                    let base = base.unwrap_or(0);
                    cut += clip_tree(&mut a.n, base + 1, &mut |id, d| {
                        depth.insert(id, d);
                    });
                    true
                });
                for id in gone {
                    if !m.rem.contains(&id) {
                        m.rem.push(id);
                    }
                }
                full.sort_unstable();
                full.dedup();
                for p in full {
                    if !m.attr.iter().any(|(id, name, _)| *id == p && name == CLIPPED_ATTR) {
                        m.attr.push((p, CLIPPED_ATTR.into(), Some(String::new())));
                    }
                }
                cut
            }
            _ => 0,
        }
    }

    /// Clips every event of a recording (what `encode` does); returns how many nodes were cut.
    pub fn events(events: &mut [DcastEvent]) -> usize {
        let mut clamp = Self::default();
        events.iter_mut().map(|e| clamp.event(e)).sum()
    }
}
