//! Timeline edits move annotations with the timeline.

use domcast_format::{DcastArchive, DcastDocument};
use domcast_opt::{EditOpts, concat, edit};
use serde_json::json;

fn archive() -> DcastArchive {
    let tree = json!([1, "#doc", {}, [[2, "html", {}, [[3, "body", {}, []]]]]]);
    let doc: DcastDocument = serde_json::from_value(json!({
        "v": 1,
        "meta": {"createdAt": "2026-12-21T00:00:00Z", "generator": "t", "title": "t", "url": "https://a.test/",
                 "viewport": {"w": 800, "h": 600, "dpr": 1}, "colorScheme": "light", "durationMs": 10000, "pages": []},
        "assets": {},
        "events": [
            [0, "kf", {"epoch": 0, "frame": {"url": "https://a.test/", "title": "t", "vp": {"w": 800, "h": 600, "dpr": 1}, "scroll": [0, 0], "sheets": [], "tree": tree}}],
            [9000, "mark", {"name": "end"}]
        ],
        "annotations": [
            {"id": "a1", "t": 1000, "dur": 2000, "kind": "chapter", "text": "intro"},
            {"id": "a2", "t": 5000, "kind": "note", "text": "middle"},
            {"id": "a3", "t": 8000, "dur": 1000, "kind": "callout", "text": "late", "target": {"sel": "#x"}}
        ]
    }))
    .unwrap();
    DcastArchive::new(doc)
}

fn spans(a: &DcastArchive) -> Vec<(String, u64, Option<u64>)> {
    a.doc.annotations.iter().map(|x| (x.id.clone(), x.t, x.dur)).collect()
}

#[test]
fn trim_cut_speed_retime_annotations() {
    let trimmed = edit(&archive(), &EditOpts { trim: Some((2000, 8500)), ..Default::default() }).unwrap();
    // a1 starts before the trim and is dropped (like markers); a3's span is clipped at the end.
    assert_eq!(spans(&trimmed), [("a2".into(), 3000, None), ("a3".into(), 6000, Some(500))]);

    let cut = edit(&archive(), &EditOpts { cuts: vec![(4000, 6000)], ..Default::default() }).unwrap();
    assert_eq!(spans(&cut), [("a1".into(), 1000, Some(2000)), ("a3".into(), 6000, Some(1000))]);

    let fast = edit(&archive(), &EditOpts { speed: Some(2.0), ..Default::default() }).unwrap();
    assert_eq!(spans(&fast), [("a1".into(), 500, Some(1000)), ("a2".into(), 2500, None), ("a3".into(), 4000, Some(500))]);
}

#[test]
fn concat_offsets_annotations_and_keeps_ids_unique() {
    let joined = concat(vec![archive(), archive()]).unwrap();
    let got = spans(&joined);
    assert_eq!(got.len(), 6);
    assert_eq!(got[3].1, 11000, "second part offset by the first part's duration");
    let mut ids: Vec<&str> = got.iter().map(|x| x.0.as_str()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 6);
}
