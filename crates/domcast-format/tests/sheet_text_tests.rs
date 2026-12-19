//! Stylesheet text is stored as `text/css` assets (SCHEMA.md §3.1).

use domcast_format::*;
use flate2::read::GzDecoder;
use std::collections::BTreeMap;
use std::io::Read;

fn el(id: u32, tag: &str, children: Vec<DomNode>) -> DomNode {
    DomNode::Element { id, tag: tag.into(), attrs: BTreeMap::new(), children, ns: None }
}

fn text(id: u32, t: &str) -> DomNode {
    DomNode::Text { id, text: t.into() }
}

const SHARED: &str = "body{margin:0;background:url(dcast://a/8f8cbb7dcf46e0bc)}";

fn archive() -> DcastArchive {
    let tree = el(0, "#doc", vec![el(1, "html", vec![
        el(2, "head", vec![el(3, "style", vec![text(4, "h1{color:red}")]), el(5, "style", vec![text(6, SHARED)])]),
        el(7, "body", vec![el(8, "h1", vec![text(9, "Hi")])]),
    ])]);
    let frame = FrameSnapshot {
        url: "https://example.com/".into(),
        title: "t".into(),
        vp: Viewport { w: 800, h: 600, dpr: 1.0, extra: Default::default() },
        color_scheme: None,
        scroll: [0.0, 0.0],
        sheets: vec![
            StyleSheetRecord { id: 1, css: SHARED.into(), media: None, disabled: None, adopted: Some(true), extra: Default::default() },
            StyleSheetRecord { id: 2, css: String::new(), media: None, disabled: None, adopted: Some(true), extra: Default::default() },
        ],
        adopted_sheets: vec![1, 2],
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
    let css = |op, sheet_id, css: Option<&str>, rule: Option<&str>| {
        EventPayload::Css(CssEvent { epoch: 0, op, sheet_id: Some(sheet_id), css: css.map(Into::into), idx: rule.map(|_| 0), rule: rule.map(Into::into), owner_id: None, sheet_ids: None, extra: Default::default() })
    };
    let doc = DcastDocument {
        v: 1,
        meta: DcastMeta {
            created_at: "2026-12-22T00:00:00Z".into(),
            generator: "test".into(),
            title: "t".into(),
            url: "https://example.com/".into(),
            viewport: Viewport { w: 800, h: 600, dpr: 1.0, extra: Default::default() },
            color_scheme: ColorScheme::Light,
            duration_ms: 400,
            pages: vec![],
            markers: vec![],
            extra: Default::default(),
        },
        assets: BTreeMap::new(),
        audio: vec![],
        annotations: vec![],
        events: vec![
            DcastEvent::new(0, EventPayload::Kf(KfEvent { epoch: 0, frame, extra: Default::default() })),
            // A style element added with its text, then its text changed.
            DcastEvent::new(100, EventPayload::Mut(MutEvent { epoch: 0, add: vec![MutAdd { p: 2, prev: Some(5), n: el(10, "style", vec![text(11, "p{x:1}")]), extra: Default::default() }], ..Default::default() })),
            DcastEvent::new(150, EventPayload::Mut(MutEvent { epoch: 0, add: vec![MutAdd { p: 10, prev: Some(11), n: text(12, "p{y:2}"), extra: Default::default() }], ..Default::default() })),
            DcastEvent::new(200, EventPayload::Mut(MutEvent { epoch: 0, txt: vec![(11, "p{x:3}".into()), (9, "Hello".into())], ..Default::default() })),
            DcastEvent::new(300, css(CssOp::Replace, 1, Some("a{b:c}"), None)),
            DcastEvent::new(400, css(CssOp::Insert, 1, None, Some("i{j:k}"))),
        ],
        extra: Default::default(),
    };
    let mut a = DcastArchive::new(doc);
    // An image the shared sheet uses: a referenced asset that is not stylesheet text.
    a.assets.insert("8f8cbb7dcf46e0bc".into(), b"png".to_vec());
    a.doc.assets.insert("8f8cbb7dcf46e0bc".into(), AssetEntry { off: 0, len: 3, mime: "image/png".into(), orig_url: None, enc: None, extra: Default::default() });
    a
}

fn stored_json(bytes: &[u8]) -> serde_json::Value {
    let meta_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let mut s = String::new();
    GzDecoder::new(&bytes[HEADER_LEN..HEADER_LEN + meta_len]).read_to_string(&mut s).unwrap();
    serde_json::from_str(&s).unwrap()
}

#[test]
fn every_stylesheet_text_is_stored_as_a_css_asset_and_the_file_round_trips() {
    let a = archive();
    let bytes = a.encode().unwrap();
    let stored = stored_json(&bytes);
    let refs = |v: &serde_json::Value| v.as_str().and_then(sheet_text_ref).map(str::to_owned);
    let ev = &stored["events"];
    let kf = &ev[0][2]["frame"];
    let sheet1 = refs(&kf["sheets"][0]["css"]).expect("sheet record text is a reference");
    assert_eq!(kf["sheets"][1]["css"], "", "an empty text has nothing to reference");
    let head = &kf["tree"][3][0][3][0][3];
    assert!(refs(&head[0][3][0][2]).is_some(), "<style> text is a reference");
    assert_eq!(refs(&head[1][3][0][2]), Some(sheet1.clone()), "the same text is one asset");
    assert!(refs(&ev[1][2]["add"][0]["n"][3][0][2]).is_some(), "added <style> text");
    assert!(refs(&ev[2][2]["add"][0]["n"][2]).is_some(), "text added to a <style>");
    assert!(refs(&ev[3][2]["txt"][0][1]).is_some(), "<style> text update");
    assert_eq!(ev[3][2]["txt"][1][1], "Hello", "other text is text");
    assert!(refs(&ev[4][2]["css"]).is_some(), "replaced sheet text");
    assert_eq!(ev[5][2]["rule"], "i{j:k}", "one inserted rule stays inline");
    let assets = stored["assets"].as_object().unwrap();
    assert_eq!(assets[&sheet1]["mime"], CSS_MIME);
    assert_eq!(assets.values().filter(|e| e["mime"] == CSS_MIME).count(), 6, "6 distinct texts");
    assert!(assets.values().filter(|e| e["mime"] == CSS_MIME).all(|e| e["enc"] == ENC_GZIP), "text is stored gzipped");
    assert!(assets.values().filter(|e| e["mime"] != CSS_MIME).all(|e| e.get("enc").is_none()), "a PNG is stored as it is");

    // Decoding gives back the same archive (the text inline, the css assets gone) ...
    let back = DcastArchive::decode(&bytes).unwrap();
    // (Asset entries' `off`/`len`/`enc` describe where they are stored in the file.)
    let placeless = |d: &DcastDocument| {
        let mut d = d.clone();
        for e in d.assets.values_mut() {
            (e.off, e.len, e.enc) = (0, 0, None);
        }
        d
    };
    assert_eq!(placeless(&back.doc), placeless(&a.doc));
    assert_eq!(back.assets, a.assets);
    assert!(verify_invariants(&back).is_empty(), "{:?}", verify_invariants(&back));
    // ... so it replays identically, and encodes to the same bytes.
    for t in [0, 100, 150, 200, 300, 400] {
        let want = reconstruct_at(&a.doc, t).unwrap().to_frame_snapshot();
        let got = reconstruct_at(&back.doc, t).unwrap().to_frame_snapshot();
        assert_eq!(serde_json::to_value(&got).unwrap(), serde_json::to_value(&want).unwrap(), "state at {t} ms");
    }
    assert_eq!(back.encode().unwrap(), bytes);
}

#[test]
fn an_edited_text_is_stored_anew_and_the_old_text_leaves_the_file() {
    let bytes = archive().encode().unwrap();
    let mut a = DcastArchive::decode(&bytes).unwrap();
    for_each_sheet_text(&mut a.doc, |v| *v = v.replace("color:red", "color:blue"));
    let again = a.encode().unwrap();
    let stored = stored_json(&again);
    // Every stored asset, decoded.
    let meta_len = u32::from_le_bytes(again[8..12].try_into().unwrap()) as usize;
    let pack = &again[HEADER_LEN + meta_len..];
    let mut all = Vec::new();
    for e in stored["assets"].as_object().unwrap().values() {
        let (off, len) = (e["off"].as_u64().unwrap() as usize, e["len"].as_u64().unwrap() as usize);
        let mut raw = Vec::new();
        if e.get("enc").is_some() {
            GzDecoder::new(&pack[off..off + len]).read_to_end(&mut raw).unwrap();
        } else {
            raw = pack[off..off + len].to_vec();
        }
        all.extend(raw);
    }
    assert!(!all.windows(9).any(|w| w == b"color:red"), "the old text is not in the file");
    assert!(all.windows(10).any(|w| w == b"color:blue"));
}

#[test]
fn a_missing_css_asset_is_reported_by_verify() {
    let mut bytes = archive().encode().unwrap();
    // Point the first sheet's reference at an asset that is not there.
    let mut stored = stored_json(&bytes);
    stored["events"][0][2]["frame"]["sheets"][0]["css"] = "dcast://a/ffffffffffffffff".into();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, serde_json::to_string(&stored).unwrap().as_bytes()).unwrap();
    let meta = gz.finish().unwrap();
    let old_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let pack = bytes.split_off(HEADER_LEN + old_len);
    bytes.truncate(8);
    bytes.extend_from_slice(&(meta.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&meta);
    bytes.extend_from_slice(&pack);
    let back = DcastArchive::decode(&bytes).unwrap();
    let v = verify_invariants(&back);
    assert!(v.iter().any(|v| v.code == "DANGLING_STYLESHEET_TEXT"), "{v:?}");
}

/// Files written before per-asset encodings (no `enc`, stylesheet text inline) read as before
/// and verify clean.
#[test]
fn an_old_file_without_encodings_still_reads() {
    let a = archive();
    let mut doc = a.doc.clone();
    let png = b"png".to_vec();
    doc.assets.get_mut("8f8cbb7dcf46e0bc").unwrap().off = 0;
    let json = serde_json::to_vec(&doc).unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, &json).unwrap();
    let meta = gz.finish().unwrap();
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&(meta.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&meta);
    bytes.extend_from_slice(&png);
    let back = DcastArchive::decode(&bytes).unwrap();
    assert_eq!(back.doc.events, a.doc.events, "inline text stays inline");
    assert_eq!(back.assets["8f8cbb7dcf46e0bc"], png);
    assert!(verify_invariants(&back).is_empty(), "{:?}", verify_invariants(&back));
    // Written again, it uses the current rules.
    let again = DcastArchive::decode(&back.encode().unwrap()).unwrap();
    assert_eq!(again.doc.events, a.doc.events);
}

#[test]
fn an_asset_whose_bytes_do_not_match_its_hash_is_reported() {
    let mut a = archive();
    a.assets.insert("8f8cbb7dcf46e0bc".into(), b"not png".to_vec());
    let back = DcastArchive::decode(&a.encode().unwrap()).unwrap();
    assert!(verify_invariants(&back).iter().any(|v| v.code == "ASSET_HASH_MISMATCH"));
}

/// A file's stylesheet text (stored as an asset) may only reference assets the file has:
/// `verify` checks the refs inside it, as for inline text.
#[test]
fn verify_checks_the_refs_inside_stylesheet_text() {
    let mut a = archive();
    for_each_sheet_text(&mut a.doc, |v| {
        if v.contains("color:red") {
            *v = "@font-face{font-family:X;src:url(dcast://a/00000000000000fe)}".into();
        }
    });
    let back = DcastArchive::decode(&a.encode().unwrap()).unwrap();
    let v = verify_invariants(&back);
    assert!(v.iter().any(|v| v.code == "DANGLING_ASSET_URL" && v.message.contains("00000000000000fe")), "{v:?}");
}
