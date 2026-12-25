//! Annotations, semantic diff and frozen-HTML export (pure functions over documents).

use domcast_format::*;
use serde_json::{Value, json};
use std::collections::HashMap;

/// A one-keyframe document with `body` children (compact tuple nodes), plus extra events.
fn doc_with(body: Value, sheets: Value, events: Value) -> DcastDocument {
    let tree = json!([1, "#doc", {}, [[2, "#d", "html"], [3, "html", {}, [[4, "head", {}, []], [5, "body", {}, body]]]]]);
    let mut evs = vec![json!([0, "kf", {"epoch": 0, "frame": {
        "url": "https://app.test/", "title": "T", "vp": {"w": 800, "h": 600, "dpr": 1},
        "colorScheme": "light", "scroll": [0, 0], "sheets": sheets, "tree": tree, "scrollbar": 0
    }}])];
    evs.extend(events.as_array().cloned().unwrap_or_default());
    serde_json::from_value(json!({
        "v": 1,
        "meta": {"createdAt": "2026-12-21T00:00:00Z", "generator": "test", "title": "T", "url": "https://app.test/",
                 "viewport": {"w": 800, "h": 600, "dpr": 1}, "colorScheme": "light", "durationMs": 5000, "pages": []},
        "assets": {},
        "events": evs
    }))
    .unwrap()
}

fn ann(t: u64, kind: &str, text: &str) -> Annotation {
    Annotation {
        id: String::new(),
        t,
        dur: None,
        kind: kind.into(),
        text: text.into(),
        target: None,
        meta: None,
        extra: Default::default(),
    }
}

// ---------------------------------------------------------------------------
// annotations
// ---------------------------------------------------------------------------

#[test]
fn annotations_add_list_remove() {
    let mut doc = doc_with(json!([[10, "button", {"id": "go"}, [[11, "#t", "Go"]]]]), json!([]), json!([]));
    assert_eq!(add_annotation(&mut doc, ann(3000, "chapter", "Second")).unwrap(), "a1");
    assert_eq!(add_annotation(&mut doc, ann(1000, "note", "First")).unwrap(), "a2");
    let mut callout = ann(2000, "callout", "Click Go");
    callout.dur = Some(500);
    callout.target = Some(AnnotationTarget { id: Some(10), sel: Some("#go".into()), extra: Default::default() });
    assert_eq!(add_annotation(&mut doc, callout).unwrap(), "a3");
    // Sorted by t regardless of insertion order.
    let order: Vec<&str> = doc.annotations.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(order, ["a2", "a3", "a1"]);

    assert_eq!(list_annotations(&doc, 2400, 2600, None).len(), 1, "span overlap");
    assert_eq!(list_annotations(&doc, 0, u64::MAX, Some("chapter"))[0].text, "Second");

    let removed = remove_annotations(&mut doc, &["a3".into()]).unwrap();
    assert_eq!(removed[0].text, "Click Go");
    assert_eq!(doc.annotations.len(), 2);
    // All-or-nothing removal.
    let e = remove_annotations(&mut doc, &["a1".into(), "nope".into()]).unwrap_err();
    assert_eq!((e.kind, e.code), (OpErrorKind::NotFound, "ANNOTATION_NOT_FOUND"));
    assert_eq!(doc.annotations.len(), 2);
}

#[test]
fn annotations_validate() {
    let mut doc = doc_with(json!([[10, "p", {}, []]]), json!([]), json!([]));
    let err = |doc: &mut DcastDocument, a: Annotation| add_annotation(doc, a).unwrap_err();
    assert_eq!(err(&mut doc, ann(0, "tooltip", "x")).code, "INVALID_ANNOTATION_KIND");
    assert_eq!(err(&mut doc, ann(0, "note", "  ")).code, "INVALID_ANNOTATION");
    let e = err(&mut doc, ann(6000, "note", "late"));
    assert_eq!((e.kind, e.code), (OpErrorKind::Invalid, "INVALID_TIMESTAMP"));
    let mut past_end = ann(4000, "note", "long");
    past_end.dur = Some(2000);
    assert_eq!(err(&mut doc, past_end).code, "INVALID_TIMESTAMP");
    let mut bad_node = ann(0, "note", "x");
    bad_node.target = Some(AnnotationTarget { id: Some(999), sel: None, extra: Default::default() });
    let e = err(&mut doc, bad_node);
    assert_eq!((e.kind, e.code), (OpErrorKind::NotFound, "NODE_NOT_FOUND"));
    let mut bad_sel = ann(0, "note", "x");
    bad_sel.target = Some(AnnotationTarget { id: None, sel: Some("[[".into()), extra: Default::default() });
    assert_eq!(err(&mut doc, bad_sel).code, "INVALID_SELECTOR");
    let mut named = ann(0, "note", "x");
    named.id = "intro".into();
    add_annotation(&mut doc, named.clone()).unwrap();
    assert_eq!(err(&mut doc, named).code, "DUPLICATE_ANNOTATION_ID");
}

#[test]
fn annotations_are_backward_compatible() {
    // A file without annotations encodes without the key; old readers see the same JSON.
    let doc = doc_with(json!([]), json!([]), json!([]));
    let v = serde_json::to_value(&doc).unwrap();
    assert!(v.get("annotations").is_none());
    // A file with annotations (and an unknown future kind) round-trips.
    let mut doc2 = doc.clone();
    doc2.annotations.push(Annotation { kind: "future-kind".into(), ..ann(1, "note", "x") });
    let bytes = DcastArchive::new(doc2.clone()).encode().unwrap();
    assert_eq!(DcastArchive::decode(&bytes).unwrap().doc.annotations, doc2.annotations);
    // Summary carries them.
    assert_eq!(inspect_summary(&doc2).annotations.len(), 1);
}

#[test]
fn retime_annotations_maps_and_drops() {
    let mut anns = vec![
        Annotation { dur: Some(1000), ..ann(1000, "note", "a") },
        ann(2500, "note", "inside-cut"),
        ann(4000, "note", "after"),
    ];
    // Cut 2000..3000.
    retime_annotations(&mut anns, |t| !(2000..3000).contains(&t), |t| if t < 2000 { t } else if t >= 3000 { t - 1000 } else { 2000 });
    let got: Vec<(u64, Option<u64>)> = anns.iter().map(|a| (a.t, a.dur)).collect();
    assert_eq!(got, [(1000, Some(1000)), (3000, None)]);
}

// ---------------------------------------------------------------------------
// semantic diff
// ---------------------------------------------------------------------------

fn list(items: &[(&str, &str)], first_id: u32) -> Value {
    let lis: Vec<Value> = items
        .iter()
        .enumerate()
        .map(|(i, (tid, text))| {
            let id = first_id + i as u32 * 2;
            json!([id, "li", {"data-testid": tid}, [[id + 1, "#t", text]]])
        })
        .collect();
    json!([[10, "h1", {}, [[11, "#t", "Todos"]]], [12, "ul", {"id": "list"}, lis]])
}

#[test]
fn diff_aligns_by_identity_then_position() {
    let a = doc_with(list(&[("t1", "Milk"), ("t2", "Dog"), ("t3", "Report")], 20), json!([]), json!([]));
    // Different node ids in B: matching must not rely on them.
    let mut b_body = list(&[("t1", "Milk"), ("t3", "Report!"), ("t4", "Call")], 100);
    b_body[0][3][0][2] = json!("Todos (3)");
    let b = doc_with(b_body, json!([]), json!([]));
    let d = semantic_diff(&a, None, &b, None).unwrap();
    assert!(!d.identical);
    let ops: Vec<(ChangeOp, &str, &str)> =
        d.changes.iter().map(|c| (c.op, c.path.as_str(), c.name.as_str())).collect();
    assert_eq!(
        ops,
        [
            (ChangeOp::Text, "html > body > h1 > #text", ""),
            (ChangeOp::Removed, "html > body > ul#list > li:nth-of-type(2)", "Dog"),
            (ChangeOp::Text, "html > body > ul#list > li:nth-of-type(2) > #text", ""),
            (ChangeOp::Added, "html > body > ul#list > li:nth-of-type(3)", "Call"),
        ]
    );
    assert_eq!(d.changes[2].text, Some([Some("Report".into()), Some("Report!".into())]));
    assert_eq!((d.changes[1].a_id, d.changes[3].b_id), (Some(22), Some(104)));
    assert_eq!((d.summary.added, d.summary.removed, d.summary.text), (1, 1, 2));
}

#[test]
fn diff_reports_attributes_inputs_and_identical() {
    let a = doc_with(json!([[10, "button", {"class": "btn"}, [[11, "#t", "Save"]]], [12, "input", {"id": "q"}, []]]), json!([]), json!([]));
    let b = doc_with(
        json!([[10, "button", {"class": "btn active", "disabled": ""}, [[11, "#t", "Save"]]], [12, "input", {"id": "q"}, []]]),
        json!([]),
        json!([[100, "inp", {"epoch": 0, "id": 12, "val": "hello"}]]),
    );
    let d = semantic_diff(&a, None, &b, None).unwrap();
    assert_eq!(d.changes.len(), 2);
    let btn = &d.changes[0];
    assert_eq!((btn.op, btn.role.as_deref(), btn.name.as_str()), (ChangeOp::Changed, Some("button"), "Save"));
    assert_eq!(btn.attrs["class"], [Some("btn".into()), Some("btn active".into())]);
    assert_eq!(btn.attrs["disabled"], [None, Some(String::new())]);
    let inp = &d.changes[1];
    assert_eq!(inp.path, "html > body > input#q");
    assert_eq!(inp.input.as_ref().unwrap()[1].as_ref().unwrap().val.as_deref(), Some("hello"));

    let same = semantic_diff(&a, None, &a, None).unwrap();
    assert!(same.identical && same.changes.is_empty());
    // Two moments of one recording.
    let early = semantic_diff(&b, Some(50), &b, Some(200)).unwrap();
    assert_eq!(early.changes.len(), 1);
    assert_eq!(semantic_diff(&a, Some(9999), &b, None).unwrap_err().code, "INVALID_TIMESTAMP");
}

#[test]
fn diff_assets_by_hash_and_original_url() {
    let mk = |hash: &str, url: &str, len: u64| {
        let mut d = doc_with(
            json!([[10, "img", {"src": format!("dcast://a/{hash}"), "alt": "logo"}, []]]),
            json!([{"id": 1, "css": "body{color:red}"}]),
            json!([]),
        );
        d.assets.insert(hash.into(), AssetEntry { off: 0, len, mime: "image/png".into(), orig_url: Some(url.into()), enc: None, extra: Default::default() });
        d
    };
    let a = mk("aaaaaaaaaaaaaaaa", "https://cdn.test/logo.png", 10);
    let b = mk("bbbbbbbbbbbbbbbb", "https://cdn.test/logo.png", 20);
    let d = semantic_diff(&a, None, &b, None).unwrap();
    // The asset changed once; the <img src> referencing it is not reported again.
    assert!(d.changes.is_empty(), "{:?}", d.changes);
    assert_eq!(d.assets.changed.len(), 1);
    assert_eq!((d.assets.changed[0][0].bytes, d.assets.changed[0][1].bytes), (10, 20));
    let c = mk("cccccccccccccccc", "https://cdn.test/other.png", 5);
    let d2 = semantic_diff(&a, None, &c, None).unwrap();
    assert_eq!((d2.assets.added.len(), d2.assets.removed.len()), (1, 1));
    assert_eq!(d2.changes[0].attrs.keys().collect::<Vec<_>>(), ["src"]);
    let mut e = c.clone();
    if let EventPayload::Kf(kf) = &mut e.events[0].payload {
        kf.frame.sheets[0].css = "body{color:blue}".into();
    }
    let d3 = semantic_diff(&c, None, &e, None).unwrap();
    assert_eq!((d3.styles.added.len(), d3.styles.removed.len()), (1, 1));
    let mut t = d3.clone();
    truncate_changes(&mut t, 0);
    let text = format_semantic_diff(&t);
    assert!(text.contains("2 stylesheets") && text.contains("+ stylesheet ") && text.contains("- stylesheet "), "{text}");
}

// ---------------------------------------------------------------------------
// frozen HTML
// ---------------------------------------------------------------------------

fn freeze(doc: &DcastDocument, assets: &HashMap<String, Vec<u8>>, opts: FreezeOpts) -> (String, FreezeReport) {
    freeze_html(doc, assets, &opts).unwrap()
}

#[test]
fn freeze_is_script_free_offline_and_sanitized() {
    let mut doc = doc_with(
        json!([
            [10, "script", {}, [[11, "#t", "alert(1)"]]],
            [12, "a", {"href": "javascript:alert(1)", "onclick": "x()"}, [[13, "#t", "bad"]]],
            [14, "a", {"href": "https://example.com/docs"}, [[15, "#t", "docs"]]],
            [16, "img", {"src": "dcast://a/aaaaaaaaaaaaaaaa", "srcset": "https://cdn.test/x.png 2x"}, []],
            [17, "img", {"src": "https://tracker.test/pixel.gif"}, []],
            [18, "div", {"style": "background:url(https://cdn.test/bg.png)"}, []],
            [19, "iframe", {"src": "https://evil.test/"}, []],
            [20, "p", {}, [[21, "#t", "1 < 2 & </p>"]]]
        ]),
        json!([{"id": 1, "css": "@import 'https://cdn.test/x.css'; .x{background:url(dcast://a/aaaaaaaaaaaaaaaa)} .y{width:expression(alert(1))}"}]),
        json!([]),
    );
    doc.assets.insert("aaaaaaaaaaaaaaaa".into(), AssetEntry { off: 0, len: 3, mime: "image/png".into(), orig_url: None, enc: None, extra: Default::default() });
    let assets = HashMap::from([("aaaaaaaaaaaaaaaa".to_string(), vec![1u8, 2, 3])]);
    let (html, report) = freeze(&doc, &assets, FreezeOpts::default());
    assert!(html.starts_with("<!DOCTYPE html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none';"));
    for bad in ["<script", "alert(1)<", "javascript:", "onclick", "tracker.test", "cdn.test", "evil.test", "expression("] {
        assert!(!html.contains(bad), "{bad} in {html}");
    }
    assert!(html.contains("href=\"https://example.com/docs\""), "hyperlinks stay");
    assert!(html.contains("<img src=\"data:image/png;base64,AQID\">"));
    assert!(html.contains(".x{background:url(\"data:image/png;base64,AQID\")}"));
    assert!(html.contains("<iframe sandbox=\"allow-same-origin\"></iframe>"));
    assert!(html.contains("1 &lt; 2 &amp; &lt;/p&gt;"));
    assert_eq!(report.assets_inlined, 1);
    assert_eq!(report.t_ms, 5000);
}

#[test]
fn freeze_restores_state() {
    let doc = doc_with(
        json!([
            [10, "input", {"id": "name"}, []],
            [11, "input", {"type": "checkbox", "checked": ""}, []],
            [12, "select", {}, [[13, "option", {"selected": ""}, [[14, "#t", "A"]]], [15, "optgroup", {}, [[16, "option", {}, [[17, "#t", "B"]]]]]]],
            [18, "textarea", {}, [[19, "#t", "old"]]],
            [20, "x-card", {}, [[21, "#s", "closed", [2], [[22, "span", {"class": "b"}, [[23, "#t", "in shadow"]]]]]]],
            [24, "button", {"class": "btn"}, [[25, "#t", "Hover me"]]],
            [26, "canvas", {"width": "10", "height": "10"}, []],
            [27, "dialog", {}, [[28, "#t", "Modal"]]],
            [29, "iframe", {}, [[30, "#f", {"url": "about:srcdoc", "title": "", "vp": {"w": 100, "h": 50, "dpr": 1}, "scroll": [0, 0], "sheets": [],
                "tree": [0, "#doc", {}, [[1, "html", {}, [[2, "body", {}, [[3, "#t", "inner \"doc\""]]]]]]]}]]]
        ]),
        json!([{"id": 2, "css": ".b{color:green}", "adopted": true}]),
        json!([
            [100, "inp", {"epoch": 0, "id": 10, "val": "Ada"}],
            [100, "inp", {"epoch": 0, "id": 11, "chk": false}],
            [100, "inp", {"epoch": 0, "id": 12, "sel": 1}],
            [100, "inp", {"epoch": 0, "id": 18, "val": "typed"}],
            [200, "ptr", {"epoch": 0, "k": "m", "x": 5, "y": 5, "id": 24, "hover": [24], "focus": 10}],
            [300, "can", {"epoch": 0, "id": 26, "asset": "aaaaaaaaaaaaaaaa", "w": 10, "h": 10}],
            [300, "mut", {"epoch": 0, "top": [{"id": 27, "kind": "dialog-modal"}]}],
            [400, "scr", {"epoch": 0, "id": 0, "x": 0, "y": 640}]
        ]),
    );
    let assets = HashMap::from([("aaaaaaaaaaaaaaaa".to_string(), vec![0u8])]);
    let (html, report) = freeze(&doc, &assets, FreezeOpts { at: Some(1000), ..Default::default() });
    assert!(html.contains("<input data-dc-s=\"focus\" id=\"name\" value=\"Ada\">"), "{html}");
    assert!(html.contains("<input type=\"checkbox\">"), "unchecked by recorded state");
    assert!(html.contains("<option>A</option><optgroup><option selected>B</option></optgroup>"));
    assert!(html.contains("<textarea>typed</textarea>"));
    assert!(html.contains("<x-card><template shadowrootmode=\"open\"><span class=\"b\">in shadow</span><style data-dc-adopted=\"2\">.b{color:green}</style></template></x-card>"));
    assert!(html.contains("<button class=\"btn\" data-dc-s=\"hover\">"), "{html}");
    assert!(html.contains("<canvas height=\"10\" style=\"background-image:url(&quot;data:application/octet-stream;base64,AA==&quot;)"));
    assert!(html.contains("<dialog data-dc-modal open>Modal</dialog>"));
    assert!(html.contains("srcdoc=\"<html><head><meta charset=&quot;utf-8&quot;>"), "{html}");
    assert!(html.contains("inner &amp;quot;doc&amp;quot;") || html.contains("inner &quot;doc&quot;"));
    assert!(html.contains("id=\"dcast-scroll\"") && html.contains("top:640px") && html.contains("scroll-initial-target:nearest"));
    assert_eq!(report.scroll, [0.0, 640.0]);
    assert_eq!(report.approximations.len(), 1, "{:?}", report.approximations);
}

/// A frozen page maps selectors the way the player does (one rule, tokenizer-based, REVIEW-V1
/// m5): interaction states onto `data-dc-s` in style-rule selectors only, and URLs through the
/// one CSS URL tokenizer, never inside comments or other strings.
#[test]
fn freeze_maps_css_like_the_player() {
    let css = r#"/* a:hover{} url(https://evil.test/c.png) */ .b:hover,.f:focus-within>i:focus{color:red}
[title=":hover"]{color:blue} @media (hover:hover){.m{color:green}} ::-webkit-scrollbar-thumb:hover{color:red}
.q::after{content:"url(https://evil.test/s.png)"} .x{background:url(https://evil.test/x.png)} :not(:defined){color:red}
dialog:modal{color:red} @import "https://evil.test/i.css";"#;
    let doc = doc_with(json!([[24, "button", {"class": "b"}, [[25, "#t", "x"]]]]), json!([{"id": 1, "css": css}]), json!([]));
    let (html, _) = freeze(&doc, &HashMap::new(), FreezeOpts::default());
    for want in [
        "/* a:hover{} url(https://evil.test/c.png) */",
        ".b[data-dc-s~=hover],.f[data-dc-s~=focus-within]>i[data-dc-s~=focus]{color:red}",
        r#"[title=":hover"]{color:blue}"#,
        "@media (hover:hover){.m{color:green}}",
        "::-webkit-scrollbar-thumb:hover{color:red}",
        r#"content:"url(https://evil.test/s.png)""#,
        r#"background:url("")"#,
        ":not(:not([data-dc-undefined])){color:red}",
        "dialog[data-dc-modal]{color:red}",
        r#"@import """#,
    ] {
        assert!(html.contains(want), "{want} in {html}");
    }
}

/// A frozen page asks for nothing that isn't in it: a font source never downloaded is no source
/// (WebKit loads the page itself for a `url("")`), and a `<link>` has nothing left to load.
#[test]
fn freeze_drops_dead_font_sources_and_links() {
    let doc = doc_with(
        json!([[24, "link", {"rel": "preload", "as": "font", "class": "l"}, []]]),
        json!([{"id": 1, "css": r#"@font-face{font-family:A;src:url("data:font/woff2;base64,AA==") format("woff2"),url("") format("truetype")}"#}]),
        json!([]),
    );
    let (html, _) = freeze(&doc, &HashMap::new(), FreezeOpts::default());
    assert!(html.contains(r#"src:url("data:font/woff2;base64,AA==") format("woff2"),local("")}"#), "{html}");
    assert!(html.contains(r#"class="l""#) && !html.contains("preload"), "{html}");
}

#[test]
fn freeze_resolves_color_scheme_and_retargets() {
    let doc = doc_with(
        json!([[10, "meta", {"name": "color-scheme", "content": "light dark"}, []], [11, "p", {}, [[12, "#t", "x"]]]]),
        json!([{"id": 1, "css": ":root{color-scheme: light dark} @media (prefers-color-scheme: dark){p{color:white}} @media screen and (prefers-color-scheme:light){p{color:black}}"},
               {"id": 3, "css": "p{margin:0}", "media": "(prefers-color-scheme: dark)"}]),
        json!([]),
    );
    let assets = HashMap::new();
    let (light, r1) = freeze(&doc, &assets, FreezeOpts::default());
    assert!(light.contains(":root{color-scheme:light}"));
    assert!(light.contains("@media (not (min-width:0px)){p{color:white}}"));
    assert!(light.contains("@media screen and (min-width:0px){p{color:black}}"));
    assert!(light.contains("<meta content=\"light\" name=\"color-scheme\">"));
    assert!(light.contains("<meta name=\"viewport\" content=\"width=800\">"));
    assert!(!r1.retargeted);
    let (dark, r2) = freeze(&doc, &assets, FreezeOpts { viewport: Some((390, 844)), color_scheme: Some(ColorScheme::Dark), at: None });
    assert!(dark.contains(":root{color-scheme:dark}"));
    assert!(dark.contains("@media (min-width:0px){p{color:white}}"));
    assert!(dark.contains("media=\"(min-width:0px)\""));
    assert!(dark.contains("<meta name=\"viewport\" content=\"width=390\">"));
    assert!(r2.retargeted && r2.viewport == [390, 844]);
    assert!(r2.approximations.iter().any(|a| a.contains("experimental")));
    assert_eq!(resolve_color_scheme_css("a{color-scheme:only light dark !important}", ColorScheme::Dark), "a{color-scheme:dark only !important}");
}

#[test]
fn retarget_document_rewrites_viewport_and_scheme_only() {
    let mut doc = doc_with(json!([]), json!([]), json!([[100, "vp", {"w": 1200, "h": 700, "dpr": 2}], [200, "ptr", {"epoch": 0, "k": "m", "x": 5, "y": 6}]]));
    let before = doc.clone();
    retarget_document(&mut doc, Some((390, 844)), Some(ColorScheme::Dark));
    assert_eq!((doc.meta.viewport.w, doc.meta.viewport.h, doc.meta.color_scheme), (390, 844, ColorScheme::Dark));
    let EventPayload::Kf(kf) = &doc.events[0].payload else { panic!() };
    assert_eq!((kf.frame.vp.w, kf.frame.color_scheme), (390, Some(ColorScheme::Dark)));
    let EventPayload::Vp(vp) = &doc.events[1].payload else { panic!() };
    assert_eq!((vp.w, vp.h, vp.dpr), (390, 844, 2.0));
    assert_eq!(doc.events[2], before.events[2], "other events untouched");
    let mut same = before.clone();
    retarget_document(&mut same, None, None);
    assert_eq!(same, before);
}
