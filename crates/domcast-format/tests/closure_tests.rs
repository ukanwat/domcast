//! A file holds exactly the closure of what its timeline references (SCHEMA.md §2).

use domcast_format::*;
use std::collections::BTreeMap;

fn el(id: u32, tag: &str, attrs: &[(&str, &str)], children: Vec<DomNode>) -> DomNode {
    let attrs = attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    DomNode::Element { id, tag: tag.into(), attrs, children, ns: None }
}

fn doc(tree: DomNode, sheets: Vec<StyleSheetRecord>) -> DcastDocument {
    let vp = Viewport { w: 800, h: 600, dpr: 1.0, extra: Default::default() };
    let frame = FrameSnapshot {
        url: "https://example.com/".into(),
        title: "t".into(),
        vp: vp.clone(),
        color_scheme: None,
        scroll: [0.0, 0.0],
        sheets,
        adopted_sheets: vec![],
        tree,
        inputs: vec![],
        top_layer: vec![],
        scrollbar: None,
        scrollbars: None,
        opaque: vec![],
        sizes: vec![],
        anims: vec![],
        trans: vec![],
        vstyle: vec![],
        fonts: None,
        webfonts: Vec::new(),
        extra: Default::default(),
    };
    DcastDocument {
        v: 1,
        meta: DcastMeta {
            created_at: "2026-12-22T00:00:00Z".into(),
            generator: "test".into(),
            title: "t".into(),
            url: "https://example.com/".into(),
            viewport: vp,
            color_scheme: ColorScheme::Light,
            duration_ms: 100,
            pages: vec![],
            markers: vec![],
            extra: Default::default(),
        },
        assets: BTreeMap::new(),
        audio: vec![],
        annotations: vec![],
        events: vec![DcastEvent::new(0, EventPayload::Kf(KfEvent { epoch: 0, frame, extra: Default::default() }))],
        extra: Default::default(),
    }
}

#[test]
fn encode_writes_only_what_the_timeline_references() {
    let mut a = DcastArchive::new(doc(el(0, "#doc", &[], vec![]), vec![]));
    let img = a.add_asset(b"img-bytes".to_vec(), "image/png", None);
    let font = a.add_asset(b"font-bytes".to_vec(), "font/woff2", None);
    let canvas = a.add_asset(b"canvas-bytes".to_vec(), "image/webp", None);
    let orphan = a.add_asset(b"never-referenced".to_vec(), "text/css", None);
    let orphan_img = a.add_asset(b"never-referenced-img".to_vec(), "image/png", None);
    let img_url = DcastArchive::asset_url(&img);
    let font_url = DcastArchive::asset_url(&font);
    // The image from an attribute; the font only from stylesheet text (stored as a text/css
    // asset, so its reference is inside that asset); the canvas frame from a `can` event.
    if let EventPayload::Kf(kf) = &mut a.doc.events[0].payload {
        kf.frame.tree = el(0, "#doc", &[], vec![el(1, "img", &[("src", &img_url)], vec![])]);
        kf.frame.sheets = vec![StyleSheetRecord {
            id: 1,
            css: format!("@font-face{{font-family:f;src:url({font_url})}}"),
            media: None,
            disabled: None,
            adopted: Some(true),
            extra: Default::default(),
        }];
    }
    a.doc.events.push(DcastEvent::new(
        10,
        EventPayload::Can(CanEvent { epoch: 0, id: 1, asset: canvas.clone(), w: 1, h: 1, extra: Default::default() }),
    ));

    let back = DcastArchive::decode(&a.encode().unwrap()).unwrap();
    for k in [&img, &font, &canvas] {
        assert!(back.doc.assets.contains_key(k), "referenced asset {k} kept");
    }
    for k in [&orphan, &orphan_img] {
        assert!(!back.doc.assets.contains_key(k), "unreferenced asset {k} dropped");
    }
    assert!(verify_invariants(&back).is_empty(), "{:?}", verify_invariants(&back));
    // Idempotent: the written file is a fixed point.
    assert_eq!(back.encode().unwrap(), DcastArchive::decode(&back.encode().unwrap()).unwrap().encode().unwrap());
}
