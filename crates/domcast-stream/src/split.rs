//! A new page becomes visible first: a keyframe of a new document is sent as a small keyframe
//! (the document skeleton, every stylesheet, and the body's content in document order up to a
//! budget) followed by ordinary `mut` add events carrying the rest, in document order, in
//! frames of a bounded size. Same event model as files; once the last of them is applied the
//! viewer's state equals the keyframe's (checked by the tests).

use domcast_format::{DcastEvent, DomNode, EventPayload, InpEvent, KfEvent, MutAdd, MutEvent, ScrEvent};
use std::collections::HashSet;

/// Serialized size (JSON bytes) of the first keyframe's tree.
pub const FIRST_TREE_BUDGET: usize = 64 * 1024;
/// Serialized size of the adds in each following frame.
pub const ADD_FRAME_BUDGET: usize = 64 * 1024;

fn json_len(n: &DomNode) -> usize {
    serde_json::to_string(n).map(|s| s.len()).unwrap_or(0)
}

fn tag_of(n: &DomNode) -> Option<String> {
    match n {
        DomNode::Element { tag, .. } => Some(tag.to_ascii_lowercase()),
        _ => None,
    }
}

/// Nodes never split (inserted as a unit): text, small widgets, shadow roots and frames.
fn keep_whole(n: &DomNode) -> bool {
    match n {
        DomNode::Element { tag, children, .. } => {
            matches!(tag.to_ascii_lowercase().as_str(), "svg" | "select")
                || children.iter().any(|c| matches!(c, DomNode::ShadowRoot { .. } | DomNode::Frame { .. }))
        }
        _ => true,
    }
}

/// Always in the first frame: what styles and labels the page.
fn render_critical(n: &DomNode) -> bool {
    matches!(tag_of(n).as_deref(), Some("style" | "link" | "meta" | "title" | "base"))
}

/// Never needed for the first paint (a replay never runs or shows them): always deferred.
fn inert(n: &DomNode) -> bool {
    matches!(tag_of(n).as_deref(), Some("script" | "noscript" | "template"))
}

/// Keeps `node`'s children in document order while they fit `budget`; descends into the first
/// one that does not fit; everything after it (and inside it, past the budget) becomes adds.
fn prune(node: &mut DomNode, budget: &mut usize, adds: &mut Vec<MutAdd>, deferred: &mut HashSet<u32>, defer_rest: &mut bool) {
    let parent = node.id();
    let DomNode::Element { children, .. } = node else { return };
    let all = std::mem::take(children);
    let mut prev: Option<u32> = None;
    for mut child in all {
        let id = child.id();
        if *defer_rest {
            collect_ids(&child, deferred);
            adds.push(MutAdd { p: parent, prev, n: child, extra: Default::default() });
            prev = Some(id);
            continue;
        }
        if inert(&child) {
            collect_ids(&child, deferred);
            adds.push(MutAdd { p: parent, prev, n: child, extra: Default::default() });
            prev = Some(id);
            continue;
        }
        let size = json_len(&child);
        if render_critical(&child) {
            children.push(child);
        } else if tag_of(&child).as_deref() == Some("head") {
            // The head's styles and labels always; its scripts later; nothing else counts.
            let mut rest = false;
            let mut unlimited = usize::MAX;
            prune(&mut child, &mut unlimited, adds, deferred, &mut rest);
            children.push(child);
        } else if size <= *budget {
            *budget = budget.saturating_sub(size);
            children.push(child);
        } else if !keep_whole(&child) && *budget > 1024 {
            // Part of it fits: keep its start, defer the rest (and everything after it).
            prune(&mut child, budget, adds, deferred, defer_rest);
            *defer_rest = true;
            children.push(child);
        } else {
            *defer_rest = true;
            collect_ids(&child, deferred);
            adds.push(MutAdd { p: parent, prev, n: child, extra: Default::default() });
        }
        prev = Some(id);
    }
}

fn collect_ids(n: &DomNode, out: &mut HashSet<u32>) {
    out.insert(n.id());
    match n {
        DomNode::Element { children, .. } | DomNode::ShadowRoot { children, .. } => {
            for c in children {
                collect_ids(c, out);
            }
        }
        _ => {}
    }
}

/// The frames to send for a new document's keyframe event: `[[kf]]` if it is small enough,
/// otherwise `[[small kf], [mut adds], …, [mut adds, inp…, scr]]`.
pub fn split_keyframe(ev: &DcastEvent) -> Vec<Vec<DcastEvent>> {
    let EventPayload::Kf(kf) = &ev.payload else { return vec![vec![ev.clone()]] };
    if json_len(&kf.frame.tree) <= FIRST_TREE_BUDGET || !kf.frame.top_layer.is_empty() {
        return vec![vec![ev.clone()]];
    }
    let mut frame = kf.frame.clone();
    let mut budget = FIRST_TREE_BUDGET;
    let mut adds = Vec::new();
    let mut deferred = HashSet::new();
    let mut defer_rest = false;
    prune(&mut frame.tree, &mut budget, &mut adds, &mut deferred, &mut defer_rest);
    if adds.is_empty() {
        return vec![vec![ev.clone()]];
    }
    // Live values of deferred inputs arrive after their nodes; so does the window scroll (a
    // shorter first document would clamp it).
    let (now_inputs, later_inputs): (Vec<_>, Vec<_>) = frame.inputs.drain(..).partition(|i| !deferred.contains(&i.id));
    frame.inputs = now_inputs;
    let scroll = frame.scroll;
    let epoch = kf.epoch;
    let t = ev.t;
    let mut frames = vec![vec![DcastEvent::new(t, EventPayload::Kf(KfEvent { epoch, frame, extra: Default::default() }))]];
    let mut batch = Vec::new();
    let mut size = 0;
    for add in adds {
        let s = json_len(&add.n);
        if size + s > ADD_FRAME_BUDGET && !batch.is_empty() {
            frames.push(vec![DcastEvent::new(t, EventPayload::Mut(MutEvent { epoch, add: std::mem::take(&mut batch), ..Default::default() }))]);
            size = 0;
        }
        size += s;
        batch.push(add);
    }
    let mut last = vec![DcastEvent::new(t, EventPayload::Mut(MutEvent { epoch, add: batch, ..Default::default() }))];
    for i in later_inputs {
        last.push(DcastEvent::new(t, EventPayload::Inp(InpEvent { epoch, id: i.id, val: i.val, chk: i.chk, sel: i.sel, extra: Default::default() })));
    }
    if scroll != [0.0, 0.0] {
        last.push(DcastEvent::new(t, EventPayload::Scr(ScrEvent { epoch, id: 0, x: scroll[0], y: scroll[1], extra: Default::default() })));
    }
    frames.push(last);
    frames
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::publish::tests::{el, frame, kf};
    use domcast_format::{InputState, VirtualDom};

    fn big_page(n: u32) -> DomNode {
        let items: Vec<DomNode> = (0..n)
            .map(|i| el(100 + i * 3, "div", &[("class", "item")], vec![el(101 + i * 3, "p", &[], vec![DomNode::text(102 + i * 3, "text ".repeat(40))])]))
            .collect();
        el(1, "html", &[], vec![
            el(2, "head", &[], vec![el(3, "title", &[], vec![DomNode::text(4, "Big")])]),
            el(5, "body", &[], vec![el(6, "main", &[], items), el(7, "input", &[("type", "text")], vec![])]),
        ])
    }

    /// After the batch, the state equals the keyframe's: same tree, inputs and scroll.
    fn assert_equivalent(ev: &DcastEvent, frames: &[Vec<DcastEvent>]) {
        let EventPayload::Kf(full) = &ev.payload else { panic!() };
        let want = VirtualDom::from_frame(full.epoch, &full.frame).to_frame_snapshot();
        let mut vd: Option<VirtualDom> = None;
        for e in frames.iter().flatten() {
            match (&mut vd, &e.payload) {
                (_, EventPayload::Kf(k)) => vd = Some(VirtualDom::from_frame(k.epoch, &k.frame)),
                (Some(v), _) => v.apply_event(e),
                (None, _) => panic!("first frame is the keyframe"),
            }
        }
        let got = vd.unwrap().to_frame_snapshot();
        assert_eq!(serde_json::to_value(&got.tree).unwrap(), serde_json::to_value(&want.tree).unwrap());
        let mut a = got.inputs.clone();
        let mut b = want.inputs.clone();
        a.sort_by_key(|i| i.id);
        b.sort_by_key(|i| i.id);
        assert_eq!(a, b);
        assert_eq!(got.scroll, want.scroll);
    }

    #[test]
    fn a_big_new_document_is_sent_visible_first_and_ends_equal() {
        let mut f = frame(big_page(600), vec![], vec![InputState { id: 7, val: Some("typed".into()), chk: None, sel: None, extra: Default::default() }]);
        f.scroll = [0.0, 300.0];
        let ev = kf(0, f);
        let frames = split_keyframe(&ev);
        assert!(frames.len() > 2, "split into {} frames", frames.len());
        let first = serde_json::to_string(&frames[0]).unwrap().len();
        assert!(first < FIRST_TREE_BUDGET + 8 * 1024, "first frame {first} B");
        for f in &frames[1..] {
            assert!(serde_json::to_string(f).unwrap().len() < ADD_FRAME_BUDGET + 8 * 1024);
        }
        // The first frame starts with the page's beginning (document order).
        assert!(serde_json::to_string(&frames[0]).unwrap().contains("\"Big\""));
        assert_equivalent(&ev, &frames);
    }

    #[test]
    fn a_small_document_is_one_keyframe() {
        let ev = kf(0, frame(big_page(3), vec![], vec![]));
        assert_eq!(split_keyframe(&ev).len(), 1);
    }

    /// Real pages: record YouTube, GitHub and Wikipedia once, split their keyframes, and check
    /// the state after the batch equals the keyframe. Needs Chrome and the network
    /// (`DOMCAST_REAL_SITES=1`).
    #[tokio::test]
    async fn real_big_pages_end_equal_after_the_batch() {
        if std::env::var_os("DOMCAST_REAL_SITES").is_none() {
            return;
        }
        for url in ["https://www.youtube.com/", "https://github.com/rust-lang/rust", "https://en.wikipedia.org/wiki/Main_Page"] {
            let recorder = domcast_cdp::CdpRecorder::start(domcast_cdp::RecordOpts { url: Some(url.into()), canvas_fps: 0, ..Default::default() })
                .await
                .expect("start");
            tokio::time::sleep(std::time::Duration::from_secs(8)).await;
            let (archive, _) = recorder.stop_with_report().await.expect("stop");
            let ev = archive.doc.events.iter().rev().find(|e| matches!(e.payload, EventPayload::Kf(_))).expect("a keyframe").clone();
            let frames = split_keyframe(&ev);
            let EventPayload::Kf(k) = &ev.payload else { unreachable!() };
            let EventPayload::Kf(first) = &frames[0][0].payload else { unreachable!() };
            let gz = |v: &[DcastEvent]| crate::frame::encode_json_bytes(crate::frame::EVENTS, 0, serde_json::to_string(v).unwrap().as_bytes()).len() / 1024;
            eprintln!(
                "{url}: gzip on the wire: whole keyframe {} KB, first frame {} KB, rest {} KB",
                gz(std::slice::from_ref(&ev)),
                gz(&frames[0]),
                frames[1..].iter().map(|f| gz(f)).sum::<usize>()
            );
            eprintln!(
                "{url}: tree {} KB, sheets {} KB -> {} frames, first frame {} KB (its tree {} KB)",
                json_len(&k.frame.tree) / 1024,
                serde_json::to_string(&k.frame.sheets).unwrap().len() / 1024,
                frames.len(),
                serde_json::to_string(&frames[0]).unwrap().len() / 1024,
                json_len(&first.frame.tree) / 1024
            );
            assert_equivalent(&ev, &frames);
        }
    }
}
