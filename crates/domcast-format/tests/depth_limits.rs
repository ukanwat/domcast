//! The format's DOM depth limit (SCHEMA.md §1, "Decode limits"): a writer clips a DOM deeper
//! than `MAX_DOM_DEPTH` instead of refusing the recording, and a reader never builds one, however
//! the file is made. Deep fixtures are generated here.

use domcast_format::{
    CLIPPED_ATTR, DcastArchive, DcastDocument, DcastError, DomNode, EventPayload, MAGIC, MAX_DOM_DEPTH, VNode, VirtualDom,
    parse_document, reconstruct_at, tree_height, verify_archive,
};
use std::io::Write;
use std::time::{Duration, Instant};

fn div(id: u32, children: Vec<DomNode>) -> DomNode {
    DomNode::Element { id, tag: "div".into(), attrs: Default::default(), children, ns: None }
}

/// `n` nested divs with ids `first..first + n`, the last holding `leaf`.
fn chain(first: u32, n: u32, leaf: DomNode) -> DomNode {
    (first..first + n).rev().fold(leaf, |inner, id| div(id, vec![inner]))
}

const HEAD: &str = r#""v":1,"meta":{"createdAt":"2026-12-22T00:00:00Z","generator":"t","title":"t","url":"https://example.test/","viewport":{"w":800,"h":600,"dpr":1},"colorScheme":"light","durationMs":1000,"pages":[]},"assets":{}"#;
const KF: &str = r##"[0,"kf",{"epoch":0,"frame":{"url":"https://example.test/","title":"t","vp":{"w":800,"h":600,"dpr":1},"scroll":[0,0],"sheets":[],"tree":[0,"#doc",{},[[1,"html",{},[[2,"body",{},[]]]]]]}}]"##;

/// A document whose keyframe body (id 2, level 3) holds `body`, followed by `events` (JSON).
fn doc(body: Option<DomNode>, events: &str) -> DcastDocument {
    let mut d = parse_document(format!("{{{HEAD},\"events\":[{KF}{events}]}}").as_bytes()).unwrap();
    if let (Some(b), EventPayload::Kf(kf)) = (body, &mut d.events[0].payload)
        && let DomNode::Element { children, .. } = &mut kf.frame.tree
        && let Some(DomNode::Element { children, .. }) = children.first_mut()
        && let Some(DomNode::Element { children, .. }) = children.first_mut()
    {
        children.push(b);
    }
    d
}

/// The file a writer that skips `encode` would make from this JSON text.
fn raw_file(json: &str) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::none()); // stored: no inflate-ratio limit in the way
    gz.write_all(json.as_bytes()).unwrap();
    let meta = gz.finish().unwrap();
    [&MAGIC[..], &(meta.len() as u32).to_le_bytes(), &4u32.to_le_bytes(), &meta].concat()
}

fn marked(v: &VirtualDom, id: u32) -> bool {
    matches!(v.nodes.get(&id), Some(VNode::Element { attrs, .. }) if attrs.contains_key(CLIPPED_ATTR))
}

/// Deepest level of a reconstructed DOM (root 1), counted up the parent links.
fn depth(v: &VirtualDom) -> usize {
    v.nodes
        .keys()
        .map(|&id| {
            let (mut d, mut cur) = (0, v.nodes.get(&id));
            while let Some(n) = cur {
                d += 1;
                assert!(d <= 100_000, "parent cycle at {id}");
                cur = n.parent().and_then(|p| v.nodes.get(&p));
            }
            d
        })
        .max()
        .unwrap_or(0)
}

/// Writers run with the CLI's large stack (deep trees are built and serialized here).
fn big_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(256 << 20).spawn(f).unwrap().join().unwrap();
}

#[test]
fn a_script_built_dom_deeper_than_the_limit_is_clipped_not_refused() {
    big_stack(|| {
        let d = doc(Some(chain(10, 2000, DomNode::Text { id: 5000, text: "leaf".into() })), "");
        let bytes = DcastArchive::new(d).encode().expect("encode never refuses a deep page");
        let back = DcastArchive::decode(&bytes).unwrap();
        let EventPayload::Kf(kf) = &back.doc.events[0].payload else { panic!() };
        assert_eq!(tree_height(&kf.frame.tree), MAX_DOM_DEPTH);
        // The body is level 3, so the div at the limit is id 10 + 1020; it is marked, the rest kept.
        let v = reconstruct_at(&back.doc, 0).unwrap();
        assert!(marked(&v, 10 + 1020));
        assert!(!v.nodes.contains_key(&(10 + 1021)) && !v.nodes.contains_key(&5000));
        assert_eq!(depth(&v), MAX_DOM_DEPTH);
        let report = verify_archive(&back);
        assert!(report.violations.is_empty(), "{:?}", report.violations);
        assert_eq!(report.warnings.len(), 1);
        assert_eq!(report.warnings[0].code, "DOM_DEPTH_CLIPPED", "{:?}", report.warnings);
    });
}

#[test]
fn an_add_below_the_limit_is_left_out_and_its_parent_marked() {
    big_stack(|| {
        // A childless div at exactly the limit (id 1030), then a child added under it, and one
        // added under its parent that brings its own 10 levels (clipped to one).
        let adds = format!(
            r##",[100,"mut",{{"epoch":0,"add":[{{"p":1030,"n":[9000,"b",{{}},[[9001,"#t","x"]]]}}]}}],[200,"mut",{{"epoch":0,"add":[{{"p":1029,"n":{}}}]}}]"##,
            serde_json::to_string(&chain(9100, 10, DomNode::Text { id: 9200, text: "y".into() })).unwrap()
        );
        let d = doc(Some(chain(10, 1020, div(1030, vec![]))), &adds);
        let back = DcastArchive::decode(&DcastArchive::new(d).encode().unwrap()).unwrap();
        let EventPayload::Mut(m) = &back.doc.events[1].payload else { panic!() };
        assert!(m.add.is_empty(), "{:?}", m.add);
        assert_eq!(m.attr, vec![(1030, CLIPPED_ATTR.to_string(), Some(String::new()))]);
        let EventPayload::Mut(m) = &back.doc.events[2].payload else { panic!() };
        assert_eq!(tree_height(&m.add[0].n), 1);
        let v = reconstruct_at(&back.doc, 1000).unwrap();
        assert!(marked(&v, 1030));
        assert!(marked(&v, 9100));
        assert_eq!(depth(&v), MAX_DOM_DEPTH);
        assert_eq!(verify_archive(&back).warnings[0].code, "DOM_DEPTH_CLIPPED");
    });
}

/// A hand-made file (no `encode`): 20,000 one-level adds, each under the last, and an add that
/// would place a node under itself. The reader stops at the limit, on a test thread's stack.
#[test]
fn a_reader_never_builds_a_dom_deeper_than_the_limit() {
    let mut events = String::new();
    for i in 0..20_000u32 {
        let p = if i == 0 { 2 } else { 10 + i - 1 };
        events += &format!(r#",[{i},"mut",{{"epoch":0,"add":[{{"p":{p},"n":[{},"div",{{}},[]]}}]}}]"#, 10 + i);
    }
    // Node 10 moved under its own child 11 (which the add also carries): ignored.
    events += r#",[20000,"mut",{"epoch":0,"add":[{"p":11,"n":[10,"div",{},[[11,"div",{},[]]]]}]}]"#;
    let bytes = raw_file(&format!("{{{HEAD},\"events\":[{KF}{events}]}}"));
    let t = Instant::now();
    let archive = DcastArchive::decode(&bytes).unwrap();
    let v = reconstruct_at(&archive.doc, 20_000).unwrap();
    assert_eq!(depth(&v), MAX_DOM_DEPTH);
    let html = v.to_html(v.root_id, usize::MAX);
    assert_eq!(html.matches("<div").count(), MAX_DOM_DEPTH - 3);
    assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
}

#[test]
fn json_nested_past_the_limit_is_rejected_before_parsing() {
    for n in [3000usize, 1_000_000] {
        let json = format!("{{{HEAD},\"events\":[{KF},[1,\"mark\",{{\"name\":\"x\",\"data\":{}{}}}]]}}", "[".repeat(n), "]".repeat(n));
        let t = Instant::now();
        let e = DcastArchive::decode(&raw_file(&json)).map(|_| ()).unwrap_err();
        assert!(matches!(e, DcastError::JsonTooDeep { .. }), "{e}");
        assert_eq!(e.code(), "JSON_TOO_DEEP");
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    }
    // Brackets inside strings don't count.
    let json = format!("{{{HEAD},\"events\":[{KF},[1,\"mark\",{{\"name\":\"{}\\\"\"}}]]}}", "[".repeat(5000));
    assert!(DcastArchive::decode(&raw_file(&json)).is_ok());
}
