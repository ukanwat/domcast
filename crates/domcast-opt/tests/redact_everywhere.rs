//! M1: a text rule reaches every string of a recording (one visitor over the whole JSON and the
//! bytes of every text asset, not a list of fields), and verification looks at the same strings.
//! B4: live, a form value is judged while it is typed.
#![recursion_limit = "256"]

use domcast_format::{DcastArchive, DcastDocument};
use domcast_opt::{LivePatch, PatchOp, PatchOpts, PatchSpec, patch, verify_no_pii, verify_patterns};
use serde_json::json;

const RULE: &str = "re:/S3CRETZQ-[a-z0-9]+/";

/// A recording with the marker in channels a field list missed.
fn seeded() -> DcastArchive {
    let doc: DcastDocument = serde_json::from_value(json!({
        "v": 1,
        "meta": { "createdAt": "2026-12-22T00:00:00Z", "generator": "test", "title": "t", "url": "http://x.test/",
                  "viewport": { "w": 800, "h": 600, "dpr": 1.0 }, "colorScheme": "light", "durationMs": 3000 },
        "assets": {},
        "events": [
            [0, "kf", { "epoch": 0, "frame": {
                "url": "http://x.test/?u=S3CRETZQ-urlq", "title": "t", "vp": { "w": 800, "h": 600, "dpr": 1.0 },
                "colorScheme": "light", "scroll": [0.0, 0.0], "sheets": [], "inputs": [],
                "tree": [1, "#doc", {}, [[2, "html", {}, [[3, "body", {}, [
                    [4, "button", { "data-testid": "S3CRETZQ-btn" }, [[5, "#t", "Go"]]],
                    [6, "iframe", {}, [[7, "#f", {
                        "url": "http://x.test/inner?k=S3CRETZQ-frameurl", "title": "S3CRETZQ-frametitle",
                        "vp": { "w": 100, "h": 100, "dpr": 1.0 }, "colorScheme": "light", "scroll": [0.0, 0.0],
                        "sheets": [], "inputs": [], "tree": [1, "#doc", {}, [[2, "html", {}, []]]] }]]],
                    [8, "img", { "src": "dcast://a/__SVG__" }]
                ]]]]]]
            } }],
            [500, "ptr", { "epoch": 0, "k": "c", "x": 1.0, "y": 1.0, "id": 4, "sel": "[data-testid=S3CRETZQ-btn]",
                "loc": { "role": "button", "name": "Go", "testId": "S3CRETZQ-btn", "css": "[data-testid=S3CRETZQ-btn]" } }],
            [600, "mark", { "name": "step-S3CRETZQ-markname", "sel": "#S3CRETZQ-marksel", "data": { "deep": ["S3CRETZQ-markdata"] } }]
        ],
        "annotations": [{ "id": "a1", "t": 100, "kind": "note", "text": "ok", "meta": { "k": "S3CRETZQ-annmeta" } }]
    }))
    .unwrap();
    let mut a = DcastArchive::new(doc);
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><text>S3CRETZQ-svgasset someone@example.com</text></svg>"#.to_vec();
    let key = a.add_asset(svg, "image/svg+xml", Some("http://x.test/img.svg?sig=S3CRETZQ-imgurl".into()));
    let json = serde_json::to_string(&a.doc).unwrap().replace("__SVG__", &key);
    a.doc = serde_json::from_str(&json).unwrap();
    a.rebuild_asset_offsets().unwrap();
    a
}

fn all_text(a: &DcastArchive) -> String {
    let mut s = serde_json::to_string(&a.doc).unwrap();
    for b in a.assets.values() {
        s.push_str(&String::from_utf8_lossy(b));
    }
    s
}

fn redact(pattern: &str) -> PatchSpec {
    PatchSpec { ops: vec![PatchOp::Redact { selector: None, pattern: Some(pattern.into()), placeholder: None, blur_class: None, blur: false, range: None }] }
}

#[test]
fn a_text_rule_reaches_every_string_and_text_asset() {
    let mut a = seeded();
    // Verification sees every channel before the rewrite, the SVG's bytes included.
    let before = verify_patterns(&a, &[RULE.into()]).unwrap();
    for loc in ["frame.url", "[2].url", "testId", "loc.css", ".sel", "name", "data", "annotations", "origUrl", "image/svg+xml"] {
        assert!(before.iter().any(|f| f.location.contains(loc)), "verify misses {loc}: {before:?}");
    }
    assert!(verify_no_pii(&a).iter().any(|f| f.location.starts_with("asset ")), "an email inside an SVG asset");
    assert!(before.iter().any(|f| f.location.ends_with(".data-testid") && f.node_id == Some(4)), "{before:?}");

    patch(&mut a, &redact(RULE), &PatchOpts::default()).unwrap();
    let text = all_text(&a);
    assert!(!text.contains("S3CRETZQ"), "{text}");
    assert!(verify_patterns(&a, &[RULE.into()]).unwrap().is_empty());
    // The rewritten SVG is a new asset, and the page points at it.
    let decoded = DcastArchive::decode(&a.encode().unwrap()).unwrap();
    let (key, entry) = decoded.doc.assets.iter().next().unwrap();
    assert_eq!(entry.mime, "image/svg+xml");
    assert_eq!(&DcastArchive::asset_hash(&decoded.assets[key]), key);
    assert!(serde_json::to_string(&decoded.doc.events).unwrap().contains(&format!("dcast://a/{key}")));
    assert!(String::from_utf8_lossy(&decoded.assets[key]).contains("[REDACTED]"));
}

#[test]
fn a_selector_rule_blanks_what_a_click_says_about_its_target() {
    let mut a = seeded();
    let spec = PatchSpec { ops: vec![PatchOp::Redact { selector: Some("button".into()), pattern: None, placeholder: None, blur_class: None, blur: false, range: None }] };
    patch(&mut a, &spec, &PatchOpts::default()).unwrap();
    let ptr = serde_json::to_value(&a.doc.events[1]).unwrap();
    assert!(!ptr.to_string().contains("S3CRETZQ"), "{ptr}");
    assert_eq!(ptr[2]["loc"]["role"], "button", "the role is kept, like a redacted element's");
}

/// Values a live stream would send for an input as it is typed, after the rule.
fn typed(pattern: &str, keys: &str) -> Vec<String> {
    let mut live = LivePatch::new(&redact(pattern)).unwrap();
    let kf: domcast_format::DcastEvent = serde_json::from_value(json!([0, "kf", { "epoch": 0, "frame": {
        "url": "http://x.test/", "title": "t", "vp": { "w": 800, "h": 600, "dpr": 1.0 }, "colorScheme": "light",
        "scroll": [0.0, 0.0], "sheets": [], "inputs": [],
        "tree": [1, "#doc", {}, [[2, "html", {}, [[3, "body", {}, [[4, "input", {}]]]]]]] } }]))
    .unwrap();
    assert!(live.apply(&mut kf.clone()));
    (1..=keys.len())
        .filter(|i| keys.is_char_boundary(*i))
        .map(|i| {
            let mut ev: domcast_format::DcastEvent =
                serde_json::from_value(json!([i * 100, "inp", { "epoch": 0, "id": 4, "val": &keys[..i] }])).unwrap();
            assert!(live.apply(&mut ev));
            serde_json::to_value(&ev).unwrap()[2]["val"].as_str().unwrap().to_string()
        })
        .collect()
}

#[test]
fn live_a_typed_value_is_masked_while_it_may_become_a_match() {
    // Every state of a secret being typed is masked, from its first character.
    let sent = typed(RULE, "S3CRETZQ-typed");
    assert!(sent.iter().all(|v| v == "[REDACTED]"), "{sent:?}");
    // Values that can't become a match pass, and a value stops being masked once it can't.
    assert_eq!(typed(RULE, "hello"), ["h", "he", "hel", "hell", "hello"]);
    assert_eq!(typed(RULE, "S3X"), ["[REDACTED]", "[REDACTED]", "S3X"]);
    assert_eq!(typed("token", "a tok!"), ["a", "a ", "[REDACTED]", "[REDACTED]", "[REDACTED]", "a tok!"]);
    // A broad rule masks broadly (over-masking, never a leak): with \d{4,} any value ending in
    // a digit may still become four of them, so it is masked whole; once the field holds a
    // match, the match is replaced in every later value; a value whose digits ended is not
    // masked.
    let sent = typed(r"re:/\d{4,}/", "pin 12345 ok");
    let (r, m) = ("[REDACTED]", "pin [REDACTED]");
    assert_eq!(sent, ["p", "pi", "pin", "pin ", r, r, r, m, m, "pin [REDACTED] ", "pin [REDACTED] o", "pin [REDACTED] ok"]);
    let sent = typed(r"re:/\d{4,}/", "room 12 ok");
    assert_eq!(sent, ["r", "ro", "roo", "room", "room ", "[REDACTED]", "[REDACTED]", "room 12 ", "room 12 o", "room 12 ok"]);
    assert!(typed("preset:pii", "4111 1111").iter().all(|v| v == "[REDACTED]"));
}
