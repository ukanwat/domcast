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
            blur: false,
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


#[test]
fn a_redacted_element_keeps_its_box_and_loses_every_other_attribute() {
    let mut a = doc(
        json!([[10, "div", {"class": "card secret", "id": "c1", "data-user": "user-42", "title": "Alice title",
                            "style": "width:300px;background-image:url(\"dcast://a/aaaaaaaaaaaaaaaa\")"}, [
            [11, "a", {"href": "/user/123?token=tok-SECRET", "aria-label": "aria-SECRET", "class": "link"}, [[12, "#t", "profile"]]],
            [13, "img", {"src": "dcast://a/aaaaaaaaaaaaaaaa", "srcset": "dcast://a/aaaaaaaaaaaaaaaa 2x", "alt": "alt-SECRET", "width": "40", "height": "40"}, []],
            [14, "video", {"poster": "https://cdn.test/poster-SECRET.png", "data-track": "trk-SECRET"}, []]
        ]], [20, "p", {"data-user": "public-user"}, [[21, "#t", "outside"]]]]),
        json!([
            [100, "mut", {"epoch": 0, "attr": [[11, "href", "/user/123?token=tok-LATER"], [11, "class", "link active"]]}],
            [200, "mut", {"epoch": 0, "add": [{"p": 10, "prev": 14, "n": [30, "a", {"href": "mailto:late-SECRET@x.io", "data-x": "x-SECRET"}, [[31, "#t", "late"]]]}]}]
        ]),
    );
    patch(&mut a, &redact(".secret"), &PatchOpts::default()).unwrap();
    let json = serde_json::to_string(&a.doc).unwrap();
    for leak in ["SECRET", "LATER", "user-42", "Alice", "token", "srcset", "dcast://a/", "poster", "href", "data-track"] {
        assert!(!json.contains(leak), "{leak} leaked: {json}");
    }
    let dom = reconstruct_at(&a.doc, 1000).unwrap();
    let VNode::Element { attrs, .. } = &dom.nodes[&10] else { panic!() };
    // Layout survives; images it painted do not.
    assert_eq!(attrs.get("id").map(String::as_str), Some("c1"));
    assert_eq!(attrs.get("class").map(String::as_str), Some("card secret"));
    assert_eq!(attrs.get("style").map(String::as_str), Some("width:300px;background-image:none"));
    let VNode::Element { attrs, .. } = &dom.nodes[&13] else { panic!() };
    assert_eq!(attrs.keys().collect::<Vec<_>>(), ["height", "width"]);
    let VNode::Element { attrs, .. } = &dom.nodes[&11] else { panic!() };
    assert_eq!(attrs.get("class").map(String::as_str), Some("link active"), "layout changes still apply");
    // Outside the redacted element nothing changes.
    let VNode::Element { attrs, .. } = &dom.nodes[&20] else { panic!() };
    assert_eq!(attrs.get("data-user").map(String::as_str), Some("public-user"));
}

#[test]
fn asset_bytes_only_redacted_nodes_used_are_not_in_the_output_file() {
    let secret_bytes = b"SECRET-IMAGE-BYTES-0123456789".to_vec();
    let public_bytes = b"PUBLIC-IMAGE-BYTES-9876543210".to_vec();
    let mut a = doc(
        json!([
            [10, "div", {"class": "secret", "style": "background:url(dcast://a/1111111111111111)"}, [
                [11, "img", {"src": "dcast://a/1111111111111111"}, []],
                [12, "canvas", {"width": "10", "height": "10"}, []]
            ]],
            [20, "img", {"src": "dcast://a/2222222222222222"}, []]
        ]),
        json!([[100, "can", {"epoch": 0, "id": 12, "asset": "3333333333333333", "w": 10, "h": 10}]]),
    );
    for (hash, bytes) in [("1111111111111111", &secret_bytes), ("2222222222222222", &public_bytes), ("3333333333333333", &secret_bytes)] {
        a.assets.insert(hash.into(), bytes.clone());
        a.doc.assets.insert(hash.into(), domcast_format::AssetEntry { off: 0, len: 0, mime: "image/png".into(), orig_url: None, enc: None, extra: Default::default() });
    }
    a.rebuild_asset_offsets().unwrap();
    patch(&mut a, &redact(".secret"), &PatchOpts::default()).unwrap();
    let packed = a.encode().unwrap();
    let back = DcastArchive::decode(&packed).unwrap();
    assert_eq!(back.doc.assets.keys().collect::<Vec<_>>(), ["2222222222222222"]);
    let contains = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
    assert!(!contains(&packed, &secret_bytes), "redacted image bytes are still packed");
    assert!(contains(&packed, &public_bytes));
    assert!(!back.doc.events.iter().any(|e| matches!(e.payload, domcast_format::EventPayload::Can(_))));
}

#[test]
fn a_range_includes_the_state_at_its_start() {
    // The secret is on screen from 0 and removed at 3000; the range starts at 2000, before any
    // event inside it. The state at 2000 shows the secret, so it must be redacted.
    let mut a = doc(
        json!([[10, "p", {"class": "secret"}, [[11, "#t", "on screen"]]]]),
        json!([[3000, "mut", {"epoch": 0, "rem": [10]}]]),
    );
    let spec = PatchSpec {
        ops: vec![PatchOp::Redact { selector: Some(".secret".into()), pattern: None, placeholder: Some(PH.into()), blur_class: None, blur: false, range: Some([2000, 4000]) }],
    };
    patch(&mut a, &spec, &PatchOpts::default()).unwrap();
    assert_eq!(reconstruct_at(&a.doc, 2500).unwrap().text_content(10), PH);
}

#[test]
fn unsupported_selector_features_are_errors_not_silent_misses() {
    for s in ["li + li", "li ~ li", "li:first-child", "li:last-child", "li:only-child", "p:empty", "li:nth-child(2)",
              "li:nth-of-type(1)", "ul:has(li)", "li:not(.done)", "li::before", "a:hover"] {
        let mut a = doc(json!([]), json!([]));
        assert!(patch(&mut a, &redact(s), &PatchOpts::default()).is_err(), "{s} must be rejected");
    }
    // An escaped colon is a literal one (Tailwind-style classes).
    let mut a = doc(json!([[10, "div", {"class": "md:flex"}, [[11, "#t", "x"]]]]), json!([]));
    patch(&mut a, &redact(r".md\:flex"), &PatchOpts::default()).unwrap();
    assert_eq!(reconstruct_at(&a.doc, 0).unwrap().text_content(10), PH);
    assert!(domcast_format::SelectorList::parse("[xlink:href]").is_ok());
}

/// A redacted element loses its pixel tile track and its media playback state, and the tile and
/// media bytes only it used are pruned; other elements keep theirs (SCHEMA §4.1/4.2).
#[test]
fn redaction_drops_tile_tracks_and_media_state_and_prunes_their_bytes() {
    use domcast_format::EventPayload;
    // Assets are content-addressed: each fake hash stands for the hash of its bytes.
    let h = |n: char| DcastArchive::asset_hash(format!("BYTES-{n}").as_bytes());
    let (h1, h2, h3, h4) = (h('1'), h('2'), h('3'), h('4'));
    let mut a = doc(
        json!([
            [10, "div", {"class": "secret"}, [
                [11, "canvas", {"width": "10", "height": "10"}, []],
                [12, "video", {"src": format!("dcast://a/{h4}")}, []]
            ]],
            [20, "canvas", {"width": "10", "height": "10"}, []]
        ]),
        json!([
            [100, "tile", {"epoch": 0, "id": 11, "w": 10, "h": 10, "box": [10.0, 10.0], "a": h1, "key": true, "codec": "vp09.00.10.08.01.06.06.06.00"}],
            [100, "tile", {"epoch": 0, "id": 20, "w": 10, "h": 10, "box": [10.0, 10.0], "a": h2, "key": true, "codec": "vp09.00.10.08.01.06.06.06.00"}],
            [150, "media", {"epoch": 0, "id": 12, "k": "play", "ct": 0.0, "p": false}],
            [200, "tile", {"epoch": 0, "id": 11, "w": 10, "h": 10, "a": h3}]
        ]),
    );
    for (n, mime) in [('1', "video/x-dcast-tile"), ('2', "video/x-dcast-tile"), ('3', "video/x-dcast-tile"), ('4', "video/mp4")] {
        let hash = h(n);
        a.assets.insert(hash.clone(), format!("BYTES-{n}").into_bytes());
        a.doc.assets.insert(hash, domcast_format::AssetEntry { off: 0, len: 0, mime: mime.into(), orig_url: None, enc: None, extra: Default::default() });
    }
    a.rebuild_asset_offsets().unwrap();
    assert!(domcast_format::verify_invariants(&a).is_empty(), "{:?}", domcast_format::verify_invariants(&a));
    patch(&mut a, &redact(".secret"), &PatchOpts::default()).unwrap();
    let back = DcastArchive::decode(&a.encode().unwrap()).unwrap();
    let tiles: Vec<u32> = back.doc.events.iter().filter_map(|e| match &e.payload { EventPayload::Tile(t) => Some(t.id), _ => None }).collect();
    assert_eq!(tiles, [20], "only the unredacted canvas keeps its track");
    assert!(!back.doc.events.iter().any(|e| matches!(e.payload, EventPayload::Media(_))));
    assert_eq!(back.doc.assets.keys().collect::<Vec<_>>(), [&h2]);
    assert!(domcast_format::verify_invariants(&back).is_empty(), "{:?}", domcast_format::verify_invariants(&back));
}

/// The same on a real tiles recording (domcast-format's canvas2d fixture): redacting the canvas
/// leaves no tile events and no tile bytes, and the file still verifies.
#[test]
fn redacting_a_recorded_tiled_canvas_removes_its_track() {
    use domcast_format::EventPayload;
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../domcast-format/tests/fixtures/canvas2d-tiles.dcast")).unwrap();
    let mut a = DcastArchive::decode(&bytes).unwrap();
    let count = |a: &DcastArchive| a.doc.events.iter().filter(|e| matches!(e.payload, EventPayload::Tile(_))).count();
    assert!(count(&a) > 10);
    patch(&mut a, &redact("canvas"), &PatchOpts::default()).unwrap();
    assert_eq!(count(&a), 0);
    assert!(!a.doc.assets.values().any(|e| e.mime == "video/x-dcast-tile"));
    let back = DcastArchive::decode(&a.encode().unwrap()).unwrap();
    assert!(domcast_format::verify_invariants(&back).is_empty(), "{:?}", domcast_format::verify_invariants(&back));
}

fn text_rules(patterns: &[&str]) -> PatchSpec {
    PatchSpec {
        ops: patterns
            .iter()
            .map(|p| PatchOp::Redact { selector: None, pattern: Some((*p).into()), placeholder: Some("[REDACTED]".into()), blur_class: None, blur: false, range: None })
            .collect(),
    }
}

const EMAIL: &str = r"re:/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/";

/// Repro of the register-page leak: typed values are recorded per keystroke, so the email and
/// name appear as every prefix ("j", "ja", … "jane.doe@exam"), which no pattern matches alone.
#[test]
fn keystroke_prefixes_of_a_matched_value_are_redacted_at_every_moment() {
    let email = "jane.doe@example.com";
    let name = "Jane Doe";
    let mut events = Vec::new();
    for (i, n) in (1..=email.len()).enumerate() {
        let t = 100 + 50 * i as u64;
        events.push(json!([t, "inp", {"epoch": 0, "id": 10, "val": &email[..n]}]));
        // Some pages mirror the value into the attribute too.
        events.push(json!([t, "mut", {"epoch": 0, "attr": [[10, "value", &email[..n]]]}]));
    }
    for (i, n) in (1..=name.len()).enumerate() {
        events.push(json!([2000 + 50 * i as u64, "inp", {"epoch": 0, "id": 11, "val": &name[..n]}]));
    }
    // A later state shows the name in text too, and the first input is cleared again.
    events.push(json!([3000, "mut", {"epoch": 0, "add": [{"p": 4, "n": [12, "p", {}, [[13, "#t", "Welcome, Jane Doe!"]]]}]}]));
    events.push(json!([3100, "inp", {"epoch": 0, "id": 10, "val": ""}]));
    let mut a = doc(json!([[10, "input", {"type": "email", "name": "email"}, []], [11, "input", {"name": "full_name"}, []]]), json!(events));
    patch(&mut a, &text_rules(&[EMAIL, "re:/Jane Doe/"]), &PatchOpts::default()).unwrap();

    for t in moments(&a.doc) {
        let dom = reconstruct_at(&a.doc, t).unwrap();
        for id in [10u32, 11] {
            let v = dom.inputs.get(&id).and_then(|i| i.val.clone()).unwrap_or_default();
            assert!(v.is_empty() || v == "[REDACTED]", "at {t}ms input {id} shows {v:?}");
        }
    }
    let json = serde_json::to_string(&a.doc).unwrap();
    for leak in ["jane", "Jane", "@example", "doe"] {
        assert!(!json.contains(leak), "{leak} leaked");
    }
    // The text keeps its context: only the match is replaced where it occurs literally.
    assert_eq!(reconstruct_at(&a.doc, 5000).unwrap().text_content(12), "Welcome, [REDACTED]!");
    assert!(verify_no_pii(&a).is_empty());
    assert!(domcast_opt::verify_patterns(&a, &[EMAIL.into(), "re:/Jane Doe/".into()]).unwrap().is_empty());
}

/// Repro of the register-page leak: the email in links is percent-encoded
/// (`/login?prefill_email=jane.doe%40example.com`), with entities and form encoding too.
#[test]
fn encoded_copies_in_urls_are_matched_redacted_and_verified() {
    let hrefs = [
        "/login?prefill_email=jane.doe%40example.com",
        "/register?email=jane.doe%2540example.com&name=Jane+Doe",
        "https://x.test/?e=jane&#46;doe&#64;example.com",
    ];
    let links: Vec<Value> = hrefs.iter().enumerate().map(|(i, h)| json!([20 + i as u32 * 2, "a", {"href": h, "class": "nav"}, [[21 + i as u32 * 2, "#t", "Sign in"]]])).collect();
    let mut a = doc(json!(links), json!([
        [500, "mut", {"epoch": 0, "add": [{"p": 4, "n": [40, "a", {"href": "/u?prefill_email=jane.doe%40example.com"}, []]}]}],
        [600, "net", {"method": "GET", "url": "https://api.test/check?email=jane.doe%40example.com", "status": 200, "durMs": 3}]
    ]));
    let before = verify_no_pii(&a);
    assert!(before.len() >= 4, "the shared normaliser lets verify see encoded emails: {before:?}");
    assert!(!domcast_opt::verify_patterns(&a, &["re:/Jane Doe/".into()]).unwrap().is_empty(), "Jane+Doe is a match");

    patch(&mut a, &text_rules(&[EMAIL, "re:/Jane Doe/"]), &PatchOpts::default()).unwrap();
    assert!(verify_no_pii(&a).is_empty(), "{:?}", verify_no_pii(&a));
    assert!(domcast_opt::verify_patterns(&a, &[EMAIL.into(), "re:/Jane Doe/".into()]).unwrap().is_empty());
    let json = serde_json::to_string(&a.doc).unwrap();
    for leak in ["jane", "Jane", "40example", "%40"] {
        assert!(!json.contains(leak), "{leak} leaked: {json}");
    }
    // Unrelated attributes and text are untouched.
    let dom = reconstruct_at(&a.doc, 1000).unwrap();
    assert_eq!(dom.text_content(20), "Sign in");
    let VNode::Element { attrs, .. } = &dom.nodes[&20] else { panic!() };
    assert_eq!(attrs.get("class").map(String::as_str), Some("nav"));
}

#[test]
fn blur_puts_a_blur_filter_on_every_matching_element_at_every_moment() {
    let spec: PatchSpec = serde_json::from_value(json!({"ops": [{"op": "redact", "selector": ".card", "blur": true}]})).unwrap();
    let mut a = doc(
        json!([[10, "div", {"class": "card", "style": "color: red;"}, [[11, "#t", "secret one"]]], [12, "p", {}, [[13, "#t", "public"]]]]),
        json!([
            [100, "mut", {"epoch": 0, "attr": [[10, "style", "color: blue"]]}],
            [200, "mut", {"epoch": 0, "attr": [[10, "style", null]]}],
            [300, "mut", {"epoch": 0, "add": [{"p": 4, "prev": 12, "n": [20, "div", {"class": "card"}, [[21, "#t", "secret two"]]]}]}],
            [400, "mut", {"epoch": 0, "attr": [[12, "class", "card"]]}]
        ]),
    );
    patch(&mut a, &spec, &PatchOpts::default()).unwrap();
    for t in moments(&a.doc) {
        let dom = reconstruct_at(&a.doc, t).unwrap();
        let cards = dom.query_selector_all(".card").unwrap();
        assert!(!cards.is_empty());
        for id in cards {
            let Some(VNode::Element { attrs, .. }) = dom.nodes.get(&id) else { panic!() };
            let style = attrs.get("style").map(String::as_str).unwrap_or("");
            assert!(style.contains("filter: blur(6px) !important"), "at {t}ms #{id} style {style:?}");
        }
        for c in content_inside(&dom, ".card") {
            assert_ne!(c, "secret one");
            assert_ne!(c, "secret two");
        }
    }
    // The page's own declarations stay beside the blur.
    let at_100 = reconstruct_at(&a.doc, 100).unwrap();
    let Some(VNode::Element { attrs, .. }) = at_100.nodes.get(&10) else { panic!() };
    assert_eq!(attrs.get("style").map(String::as_str), Some("color: blue; filter: blur(6px) !important"));
    // `--redact` alone adds no filter.
    let mut b = doc(json!([[10, "div", {"class": "card"}, [[11, "#t", "x"]]]]), json!([]));
    patch(&mut b, &redact(".card"), &PatchOpts::default()).unwrap();
    let Some(VNode::Element { attrs, .. }) = reconstruct_at(&b.doc, 0).unwrap().nodes.get(&10).cloned() else { panic!() };
    assert!(!attrs.contains_key("style"));
}
