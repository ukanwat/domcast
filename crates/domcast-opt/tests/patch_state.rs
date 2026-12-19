//! Selector patch ops apply to the reconstructed STATE at every moment, not only to the nodes a
//! keyframe happens to contain. Regression tests for nodes that appear, change, or start matching
//! after the first keyframe, plus a randomized property test.

use domcast_format::{
    DcastArchive, DcastDocument, VNode, VirtualDom, reconstruct_at, search_timeline,
};
use domcast_opt::{PatchOp, PatchOpts, PatchSpec, patch, verify_no_pii};
use serde_json::{Value, json};

const PH: &str = "••••-••••";

fn redact(sel: &str) -> PatchSpec {
    PatchSpec {
        ops: vec![PatchOp::Redact {
            selector: Some(sel.into()),
            pattern: None,
            placeholder: Some(PH.into()),
            blur_class: None,
            range: None,
        }],
    }
}

fn doc(body: Value, events: Value) -> DcastArchive {
    let tree = json!([1, "#doc", {}, [[2, "html", {}, [[3, "head", {}, []], [4, "body", {}, body]]]]]);
    let mut evs = vec![json!([0, "kf", {"epoch": 0, "frame": {"url": "https://a.test/", "title": "t",
        "vp": {"w": 800, "h": 600, "dpr": 1}, "scroll": [0, 0], "sheets": [], "tree": tree}}])];
    evs.extend(events.as_array().cloned().unwrap_or_default());
    let d: DcastDocument = serde_json::from_value(json!({
        "v": 1,
        "meta": {"createdAt": "2026-12-21T00:00:00Z", "generator": "t", "title": "t", "url": "https://a.test/",
                 "viewport": {"w": 800, "h": 600, "dpr": 1}, "colorScheme": "light", "durationMs": 10000, "pages": []},
        "assets": {},
        "events": evs
    }))
    .unwrap();
    DcastArchive::new(d)
}

/// Every timestamp at which the state can change, plus the end.
fn moments(doc: &DcastDocument) -> Vec<u64> {
    let mut ts: Vec<u64> = doc.events.iter().map(|e| e.t).collect();
    ts.push(doc.computed_duration_ms());
    ts.dedup();
    ts
}

/// Text nodes, text-bearing attributes and form values found inside elements matching `sel`.
fn content_inside(dom: &VirtualDom, sel: &str) -> Vec<String> {
    let mut out = Vec::new();
    for id in dom.query_selector_all(sel).unwrap() {
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            match dom.nodes.get(&n) {
                Some(VNode::Text { text, .. }) if !text.trim().is_empty() => out.push(text.clone()),
                Some(VNode::Element { attrs, children, .. }) => {
                    for k in ["value", "title", "aria-label", "placeholder", "alt"] {
                        if let Some(v) = attrs.get(k) {
                            out.push(v.clone());
                        }
                    }
                    if let Some(v) = dom.inputs.get(&n).and_then(|i| i.val.clone()) {
                        out.push(v);
                    }
                    stack.extend(children);
                }
                Some(VNode::ShadowRoot { children, .. }) => stack.extend(children),
                _ => {}
            }
        }
    }
    out
}

/// After redacting `sel`, no reconstructed state at any moment has anything but the placeholder
/// inside an element matching `sel`.
fn assert_redacted_everywhere(a: &DcastArchive, sel: &str) {
    for t in moments(&a.doc) {
        let dom = reconstruct_at(&a.doc, t).unwrap();
        for c in content_inside(&dom, sel) {
            assert_eq!(c, PH, "at {t}ms '{sel}' still shows {c:?}");
        }
    }
}

#[test]
fn site_todo_repro_labels_added_after_the_first_keyframe_are_redacted() {
    // Recorded with `domcast rec` from the feat/site todo demo (site/rec/todo.dcast @ bf6988b):
    // the list items are added by mutations after the first keyframe.
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/site-todo.dcast")).unwrap();
    let mut a = DcastArchive::decode(&bytes).unwrap();
    let before = reconstruct_at(&a.doc, 7000).unwrap();
    assert!(content_inside(&before, "#list label").iter().any(|t| t == "Write the format spec"));
    assert!(!search_timeline(&a.doc, "Record a real site").is_empty());

    let report = patch(&mut a, &redact("#list label"), &PatchOpts::default()).unwrap();
    assert!(report.total_matches >= 4);
    assert_redacted_everywhere(&a, "#list label");
    // The only remaining hits are the "What needs doing?" textbox (n3) the user typed into,
    // which is outside the selector; redacting it too leaves nothing.
    for q in ["Record a real site", "Write the format spec", "Ship the player", "Ask a friend"] {
        let hits = search_timeline(&a.doc, q);
        assert!(hits.iter().all(|h| h.node_id == 3), "{q} still found: {hits:?}");
    }
    patch(&mut a, &redact("#new"), &PatchOpts::default()).unwrap();
    for q in ["Record a real site", "Write the format spec", "Ship the player", "Ask a friend"] {
        assert!(search_timeline(&a.doc, q).is_empty(), "{q} still found");
    }
    // Only the labels changed: the tags beside them and the structure are intact.
    let after = reconstruct_at(&a.doc, 7000).unwrap();
    assert_eq!(after.query_selector_all("#list li").unwrap(), before.query_selector_all("#list li").unwrap());
    assert!(!search_timeline(&a.doc, "docs").is_empty());
}

#[test]
fn later_nodes_text_changes_attrs_inputs_and_click_labels_are_redacted() {
    let mut a = doc(
        json!([[10, "ul", {"id": "list"}, [[11, "li", {}, [[12, "label", {}, [[13, "#t", "first secret"]]]]]]]]),
        json!([
            // A new item under the matched ancestor (the selector needs the ancestor to match).
            [100, "mut", {"epoch": 0, "add": [{"p": 10, "prev": 11, "n": [20, "li", {}, [[21, "label", {"title": "tip secret"}, [[22, "#t", "second secret"]]], [23, "input", {"value": "typed secret"}, []]]]}]}],
            // Text inside a later node changes.
            [200, "mut", {"epoch": 0, "txt": [[22, "edited secret"]]}],
            [250, "mut", {"epoch": 0, "attr": [[21, "aria-label", "aria secret"]]}],
            [300, "inp", {"epoch": 0, "id": 23, "val": "live secret"}],
            [400, "ptr", {"epoch": 0, "k": "c", "x": 1, "y": 1, "id": 22, "label": "second secret",
                          "loc": {"role": "generic", "name": "edited secret", "text": "edited secret", "css": "label"}}]
        ]),
    );
    patch(&mut a, &redact("#list li"), &PatchOpts::default()).unwrap();
    assert_redacted_everywhere(&a, "#list li");
    let json = serde_json::to_string(&a.doc).unwrap();
    assert!(!json.contains("secret"), "{json}");
}

#[test]
fn an_element_that_matches_only_later_is_redacted_in_every_state() {
    let mut a = doc(
        json!([[10, "p", {"class": "plain"}, [[11, "#t", "card 4242"]]], [12, "p", {}, [[13, "#t", "public"]]]]),
        json!([[500, "mut", {"epoch": 0, "attr": [[10, "class", "plain private"]]}]]),
    );
    patch(&mut a, &redact(".private"), &PatchOpts::default()).unwrap();
    assert_redacted_everywhere(&a, ".private");
    // Union over time: the node is erased before it matched too (it is the same node).
    assert_eq!(reconstruct_at(&a.doc, 0).unwrap().text_content(10), PH);
    assert_eq!(reconstruct_at(&a.doc, 0).unwrap().text_content(12), "public");
}

#[test]
fn node_ids_are_per_epoch() {
    // Epoch 1 reuses node id 11 for unrelated, unmatched content.
    let mut a = doc(
        json!([[10, "div", {"class": "secret"}, [[11, "#t", "hidden"]]]]),
        json!([
            [100, "nav", {"epoch": 1, "url": "https://a.test/2", "title": "2", "kind": "load"}],
            [100, "kf", {"epoch": 1, "frame": {"url": "https://a.test/2", "title": "2", "vp": {"w": 800, "h": 600, "dpr": 1},
                "scroll": [0, 0], "sheets": [], "tree": [1, "#doc", {}, [[2, "html", {}, [[4, "body", {}, [[10, "div", {}, [[11, "#t", "visible"]]]]]]]]]}}],
            [200, "mut", {"epoch": 1, "txt": [[11, "still visible"]]}]
        ]),
    );
    patch(&mut a, &redact(".secret"), &PatchOpts::default()).unwrap();
    assert_eq!(reconstruct_at(&a.doc, 50).unwrap().text_content(10), PH);
    assert_eq!(reconstruct_at(&a.doc, 300).unwrap().text_content(10), "still visible");
}

#[test]
fn remove_and_set_follow_the_state() {
    let body = json!([[10, "ul", {"id": "list"}, [[11, "li", {}, [[12, "#t", "keep"]]]]]]);
    let events = json!([
        [100, "mut", {"epoch": 0, "add": [{"p": 10, "prev": 11, "n": [20, "li", {"class": "toast"}, [[21, "#t", "toast"]]]}]}],
        // Added after the toast, anchored to it; the toast's text changes later.
        [200, "mut", {"epoch": 0, "add": [{"p": 10, "prev": 20, "n": [30, "li", {}, [[31, "#t", "after"]]]}]}],
        [300, "mut", {"epoch": 0, "txt": [[21, "toast 2"]], "add": [{"p": 20, "n": [40, "b", {}, [[41, "#t", "inner"]]]}]}],
        [400, "mut", {"epoch": 0, "add": [{"p": 10, "prev": 30, "n": [50, "li", {}, [[51, "#t", "late"]]]}]}],
        [500, "mut", {"epoch": 0, "attr": [[50, "class", "toast"]]}]
    ]);
    let mut removed = doc(body.clone(), events.clone());
    let spec = PatchSpec { ops: vec![PatchOp::Remove { selector: ".toast".into(), range: None }] };
    let r = patch(&mut removed, &spec, &PatchOpts::default()).unwrap();
    assert_eq!(r.total_matches, 2);
    for t in moments(&removed.doc) {
        let dom = reconstruct_at(&removed.doc, t).unwrap();
        assert!(dom.query_selector_all(".toast").unwrap().is_empty(), "toast at {t}");
    }
    // "after" sits after "keep" (its anchor was the removed toast), in order.
    assert_eq!(reconstruct_at(&removed.doc, 1000).unwrap().text_content(10), "keep after");

    let mut set = doc(body, events);
    let spec = PatchSpec {
        ops: vec![PatchOp::Set { selector: ".toast".into(), attr: "data-hide".into(), value: Some("1".into()), range: None }],
    };
    patch(&mut set, &spec, &PatchOpts::default()).unwrap();
    let dom = reconstruct_at(&set.doc, 1000).unwrap();
    assert_eq!(dom.query_selector_all("[data-hide='1']").unwrap(), vec![20, 50]);
}

#[test]
fn pii_preset_covers_later_text_click_labels_and_annotations() {
    let mut a = doc(json!([[10, "p", {}, [[11, "#t", "hi"]]]]), json!([
        [100, "mut", {"epoch": 0, "txt": [[11, "mail bob@corp.io"]]}],
        [200, "ptr", {"epoch": 0, "k": "c", "x": 1, "y": 1, "id": 10, "label": "bob@corp.io"}]
    ]));
    a.doc.annotations.push(serde_json::from_value(json!({"id": "a1", "t": 300, "kind": "note", "text": "ping bob@corp.io"})).unwrap());
    assert_eq!(verify_no_pii(&a).len(), 3);
    domcast_opt::redact_pii(&mut a).unwrap();
    assert!(verify_no_pii(&a).is_empty());
    assert_eq!(a.doc.annotations[0].text, "ping [REDACTED]");
}

/// Deterministic xorshift, so the property test needs no dependency and is reproducible.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn pick(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[test]
fn property_redacted_selector_never_shows_original_content_at_any_moment() {
    const SEL: &str = ".secret, section label";
    for seed in 1..=60u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut a = doc(json!([[10, "section", {}, []], [11, "div", {}, []]]), json!([]));
        let mut dom = reconstruct_at(&a.doc, 0).unwrap();
        let mut next_id = 100u32;
        let mut events = Vec::new();
        for step in 0..25u64 {
            let t = 100 * (step + 1);
            let elements: Vec<u32> = dom
                .nodes
                .iter()
                .filter_map(|(id, n)| match n {
                    VNode::Element { tag, .. } if !["#doc", "html", "head"].contains(&tag.as_str()) => Some(*id),
                    _ => None,
                })
                .collect();
            let texts: Vec<u32> =
                dom.nodes.iter().filter_map(|(id, n)| matches!(n, VNode::Text { .. }).then_some(*id)).collect();
            let ev = match rng.pick(5) {
                0 | 1 => {
                    let p = elements[rng.pick(elements.len())];
                    let tag = ["label", "span", "div", "input"][rng.pick(4)];
                    let class = if rng.pick(3) == 0 { "secret" } else { "plain" };
                    let (el, tx) = (next_id, next_id + 1);
                    next_id += 2;
                    let mut attrs = json!({"class": class});
                    let kids = if tag == "input" {
                        attrs["value"] = json!(format!("val{el}"));
                        json!([])
                    } else {
                        json!([[tx, "#t", format!("tok{tx}")]])
                    };
                    json!([t, "mut", {"epoch": 0, "add": [{"p": p, "n": [el, tag, attrs, kids]}]}])
                }
                2 if !texts.is_empty() => {
                    let id = texts[rng.pick(texts.len())];
                    json!([t, "mut", {"epoch": 0, "txt": [[id, format!("tok{id}-{step}")]]}])
                }
                3 => {
                    let id = elements[rng.pick(elements.len())];
                    let class = if rng.pick(2) == 0 { "secret" } else { "plain" };
                    json!([t, "mut", {"epoch": 0, "attr": [[id, "class", class]]}])
                }
                _ => {
                    let movable: Vec<u32> = elements.iter().copied().filter(|&e| e >= 100).collect();
                    if movable.is_empty() {
                        continue;
                    }
                    let id = movable[rng.pick(movable.len())];
                    let p = elements[rng.pick(elements.len())];
                    if p == id || dom.ancestors_of(p).contains(&id) {
                        continue;
                    }
                    // Move: remove then re-add the same subtree under a new parent.
                    let n = dom.to_frame_snapshot_subtree(id);
                    json!([t, "mut", {"epoch": 0, "rem": [id], "add": [{"p": p, "n": n}]}])
                }
            };
            let e: domcast_format::DcastEvent = serde_json::from_value(ev).unwrap();
            dom.apply_event(&e);
            events.push(e);
        }
        a.doc.events.extend(events);
        let original = a.clone();
        patch(&mut a, &redact(SEL), &PatchOpts::default()).unwrap();
        assert_redacted_everywhere(&a, SEL);
        // Nothing else changed shape: same nodes at every moment.
        for t in moments(&a.doc) {
            let x = reconstruct_at(&a.doc, t).unwrap();
            let y = reconstruct_at(&original.doc, t).unwrap();
            assert_eq!(x.nodes.keys().collect::<Vec<_>>(), y.nodes.keys().collect::<Vec<_>>(), "seed {seed} t {t}");
        }
    }
}

trait Subtree {
    fn to_frame_snapshot_subtree(&self, id: u32) -> Value;
}

impl Subtree for VirtualDom {
    fn to_frame_snapshot_subtree(&self, id: u32) -> Value {
        match self.nodes.get(&id) {
            Some(VNode::Text { text, .. }) => json!([id, "#t", text]),
            Some(VNode::Element { tag, attrs, children, .. }) => {
                let kids: Vec<Value> = children.iter().map(|c| self.to_frame_snapshot_subtree(*c)).collect();
                json!([id, tag, attrs, kids])
            }
            _ => json!([id, "#c", ""]),
        }
    }
}

