//! Forward compatibility (SCHEMA.md §4.3): what a newer writer adds is read, kept and written
//! back; a feature a reader must understand and doesn't is refused with its own code.

use domcast_format::{DcastArchive, EventPayload, MAGIC, reconstruct_at, verify_archive};
use std::io::{Read, Write};

const HEAD: &str = r#""v":1,"meta":{"createdAt":"2026-12-22T00:00:00Z","generator":"t","title":"t","url":"https://example.test/","viewport":{"w":800,"h":600,"dpr":1.0,"hdr":true},"colorScheme":"light","durationMs":1000,"pages":[],"future":{"x":[1,2]}},"assets":{},"futureTop":"kept""#;
const KF: &str = r##"[0,"kf",{"epoch":0,"frame":{"url":"https://example.test/","title":"t","vp":{"w":800,"h":600,"dpr":1.0},"scroll":[0.0,0.0],"sheets":[],"tree":[0,"#doc",{},[[1,"html",{},[[2,"body",{},[[3,"#t","hi"]]]]]]],"futureFrame":7},"futureKf":"k"}]"##;
const LATER: &str = r#",[10,"zzz",{"epoch":0,"id":2,"what":{"deep":[1,"two",3.5]}}],[20,"mut",{"epoch":0,"txt":[[3,"ho"]],"futureMut":null}],[30,"scr",{"epoch":0,"id":0,"x":0.0,"y":5.0,"inertia":0.5}]"#;

fn file_with(json: &str, flags: u32) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(json.as_bytes()).unwrap();
    let meta = gz.finish().unwrap();
    [&MAGIC[..], &(meta.len() as u32).to_le_bytes(), &flags.to_le_bytes(), &meta].concat()
}

fn json_of(bytes: &[u8]) -> serde_json::Value {
    let len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let mut s = String::new();
    flate2::read::GzDecoder::new(&bytes[16..16 + len]).read_to_string(&mut s).unwrap();
    serde_json::from_str(&s).unwrap()
}

fn newer() -> (Vec<u8>, serde_json::Value) {
    let json = format!("{{{HEAD},\"events\":[{KF}{LATER}]}}");
    (file_with(&json, 4), serde_json::from_str(&json).unwrap())
}

#[test]
fn unknown_event_codes_and_fields_survive_decode_and_encode() {
    let (bytes, written) = newer();
    let archive = DcastArchive::decode(&bytes).expect("a newer writer's file decodes");
    let EventPayload::Unknown(u) = &archive.doc.events[1].payload else { panic!("{:?}", archive.doc.events[1]) };
    assert_eq!(u.code, "zzz");
    // Readers skip it: the state at 20 ms is the keyframe plus the mut.
    let v = reconstruct_at(&archive.doc, 30).unwrap();
    assert!(v.to_html(v.root_id, 100).contains("ho"));
    let back = json_of(&archive.encode().unwrap());
    let mut expected = written.clone();
    // `meta.markers` is an index rebuilt on write; nothing else may change.
    expected["meta"]["markers"] = back["meta"]["markers"].clone();
    if back["meta"].get("markers").is_none() {
        expected["meta"].as_object_mut().unwrap().remove("markers");
    }
    assert_eq!(back, expected);
}

#[test]
fn an_unknown_must_understand_flag_is_refused_with_its_own_code() {
    let (bytes, _) = newer();
    let mut b = bytes.clone();
    b[12..16].copy_from_slice(&(4u32 | 1 << 20).to_le_bytes());
    let e = DcastArchive::decode(&b).unwrap_err();
    assert_eq!(e.code(), "UNSUPPORTED_FEATURE", "{e}");
    assert!(e.to_string().contains("0x00100000"), "{e}");
    // A reserved bit below 16 is not must-understand.
    b[12..16].copy_from_slice(&(4u32 | 1 << 9).to_le_bytes());
    DcastArchive::decode(&b).expect("optional bits are ignored");
}

#[test]
fn decreasing_t_fails_verify() {
    let json = format!("{{{HEAD},\"events\":[{KF},[50,\"log\",{{\"lvl\":\"log\",\"text\":\"a\"}}],[40,\"log\",{{\"lvl\":\"log\",\"text\":\"b\"}}]]}}");
    let archive = DcastArchive::decode(&file_with(&json, 4)).unwrap();
    let report = verify_archive(&archive);
    assert!(report.violations.iter().any(|v| v.code == "NON_MONOTONIC_TIMESTAMP"), "{:?}", report.violations);
}

/// m6: a key already naming other bytes is never reused. Real 64-bit prefix clashes need about
/// 2^32 hashes to make, so the clash is planted (as a hostile file can hold one).
#[test]
fn an_asset_key_taken_by_other_bytes_is_not_reused() {
    let (bytes, _) = newer();
    let mut a = DcastArchive::decode(&bytes).unwrap();
    let real = b"<svg>the real image</svg>".to_vec();
    let short = DcastArchive::asset_hash(&real);
    a.assets.insert(short.clone(), b"other bytes".to_vec());
    let key = a.add_asset(real.clone(), "image/svg+xml", None);
    assert_eq!(key.len(), 64, "the full hash, not {short}");
    assert_eq!(a.assets[&key], real);
    assert_eq!(a.assets[&short], b"other bytes");
    // Same for a stylesheet text that clashes with an asset.
    let css = "p { color: #c0ffee }".to_string();
    let mut b = DcastArchive::decode(&bytes).unwrap();
    b.assets.insert(DcastArchive::asset_hash(css.as_bytes()), b"not css".to_vec());
    b.doc.assets.insert(DcastArchive::asset_hash(css.as_bytes()), domcast_format::AssetEntry { off: 0, len: 7, mime: "image/png".into(), orig_url: None, enc: None, extra: Default::default() });
    let EventPayload::Kf(kf) = &mut b.doc.events[0].payload else { panic!() };
    kf.frame.sheets.push(domcast_format::StyleSheetRecord { id: 1, css: css.clone(), media: None, disabled: None, adopted: None, extra: Default::default() });
    let back = DcastArchive::decode(&b.encode().unwrap()).unwrap();
    let EventPayload::Kf(kf) = &back.doc.events[0].payload else { panic!() };
    assert_eq!(kf.frame.sheets[0].css, css);
}
