//! The `.dcast` node id space. The engine owns it: one allocator hands out ids 1, 2, 3, ... in
//! the order the engine first sees a node, so the same CDP event sequence gives the same ids on
//! every host. Chrome's `backendNodeId`s (per renderer process, handed out in the order a
//! DevTools client first asks for a node) stay behind the private map and never reach a file.

use std::collections::HashMap;

/// The page target's key in the map. Out-of-process frames are keyed by their frame id.
pub(crate) const MAIN: &str = "";

#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    /// A DOM node: (frame of the target that owns it, its `backendNodeId` there).
    Node(String, u64),
    /// A node only the `.dcast` tree has (`#f` wrapper, stylesheet text), one per owner and slot.
    Synth(u32, u8),
}

#[derive(Default)]
pub(crate) struct NodeIds {
    ids: HashMap<Key, u32>,
    /// `keys[id - 1]` is the key of `id`.
    keys: Vec<Key>,
}

impl NodeIds {
    fn alloc(&mut self, key: Key) -> u32 {
        if let Some(id) = self.ids.get(&key) {
            return *id;
        }
        self.keys.push(key.clone());
        let id = u32::try_from(self.keys.len()).expect("fewer than 2^32 nodes");
        self.ids.insert(key, id);
        id
    }

    /// The id of a DOM node, allocated when first seen.
    pub fn node(&mut self, frame: &str, backend: u64) -> u32 {
        self.alloc(Key::Node(frame.to_string(), backend))
    }

    /// The id of a DOM node seen before, if any.
    pub fn get(&self, frame: &str, backend: u64) -> Option<u32> {
        self.ids.get(&Key::Node(frame.to_string(), backend)).copied()
    }

    /// The id of an owner's synthetic node in `slot`, allocated when first seen.
    pub fn synth(&mut self, owner: u32, slot: u8) -> u32 {
        self.alloc(Key::Synth(owner, slot))
    }

    /// Frame and `backendNodeId` of a DOM node id (`None` for synthetic or unknown ids).
    pub fn backend(&self, id: u32) -> Option<(&str, u64)> {
        match self.keys.get((id as usize).checked_sub(1)?)? {
            Key::Node(frame, b) => Some((frame.as_str(), *b)),
            Key::Synth(..) => None,
        }
    }

    pub fn is_synthetic(&self, id: u32) -> bool {
        matches!(id.checked_sub(1).and_then(|i| self.keys.get(i as usize)), Some(Key::Synth(..)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_first_seen_order_and_independent_of_backend_ids() {
        let mut a = NodeIds::default();
        let mut b = NodeIds::default();
        // The same nodes, which two hosts' Chromes numbered differently.
        let ids_a: Vec<u32> = [900, 17, 4_000_000_123].iter().map(|n| a.node(MAIN, *n)).collect();
        let ids_b: Vec<u32> = [5, 6, 7].iter().map(|n| b.node(MAIN, *n)).collect();
        assert_eq!(ids_a, vec![1, 2, 3]);
        assert_eq!(ids_a, ids_b);
        assert_eq!(a.node(MAIN, 17), 2, "stable");
        // An out-of-process frame's backend ids may repeat the page's: a separate key.
        assert_eq!(a.node("F1", 17), 4);
        assert_eq!(a.synth(2, 0), 5);
        assert_eq!(a.backend(4), Some(("F1", 17)));
        assert_eq!(a.backend(3), Some((MAIN, 4_000_000_123)), "no truncation");
        assert_eq!(a.backend(5), None);
        assert!(a.is_synthetic(5) && !a.is_synthetic(1) && !a.is_synthetic(0));
        assert_eq!(a.get(MAIN, 6), None);
    }
}
