//! One recording, watched or not (B4/M3), sans-IO: the same engine events go into a file
//! sink alone and into a file sink with a live stream beside it. The two saved files are
//! byte-identical once redacted with the same rules (no normalisation: the events are the same),
//! and a viewer of the stream receives none of the seeded secrets, not even the start of a value
//! still being typed.

use domcast_cdp::engine::{ArchiveSink, EventSink};
use domcast_format::{DcastEvent, DcastMeta, FrameSnapshot};
use domcast_opt::PatchSpec;
use domcast_stream::{LiveStream, StreamOpts, frame};
use futures_util::StreamExt;
use serde_json::json;
use std::io::Read;
use std::time::Duration;

const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg"><text y="20">S3CRETZQ-svgasset</text></svg>"#;

fn rules() -> PatchSpec {
    serde_json::from_value(json!({ "ops": [
        { "op": "redact", "match": "re:/S3CRETZQ-[a-z0-9]+/" },
        { "op": "redact", "selector": ".secret" }
    ] }))
    .unwrap()
}

fn page() -> serde_json::Value {
    json!({
        "url": "http://x.test/?u=S3CRETZQ-urlq", "title": "t", "vp": { "w": 800, "h": 600, "dpr": 1.0 },
        "colorScheme": "light", "scroll": [0.0, 0.0], "sheets": [],
        "tree": [1, "#doc", {}, [[2, "html", {}, [[3, "body", {}, [
            [4, "input", { "id": "a" }],
            [10, "input", { "id": "b" }],
            [5, "div", { "id": "box", "class": "plain" }, [[6, "#t", "card on file S3CRETZQ-later"]]],
            [7, "img", { "src": "http://x.test/img.svg" }],
            [8, "button", { "data-testid": "S3CRETZQ-btn" }, [[9, "#t", "Go"]]]
        ]]]]]],
        "inputs": []
    })
}

/// What the engine emits for a page where someone types a secret, then the box becomes `.secret`.
fn events() -> Vec<DcastEvent> {
    let mut v = vec![json!([0, "kf", { "epoch": 0, "frame": page() }])];
    let typed = "S3CRETZQ-typed";
    for i in 1..=typed.len() {
        v.push(json!([100 * i as u64, "inp", { "epoch": 0, "id": 4, "val": &typed[..i] }]));
    }
    v.push(json!([1600, "inp", { "epoch": 0, "id": 10, "val": "hello 1234" }]));
    v.push(json!([1700, "mut", { "epoch": 0, "attr": [[5, "class", "secret"]] }]));
    v.push(json!([1800, "ptr", { "epoch": 0, "k": "c", "x": 1.0, "y": 1.0, "id": 8, "sel": "button",
        "loc": { "role": "button", "name": "Go", "testId": "S3CRETZQ-btn", "css": "[data-testid=S3CRETZQ-btn]" } }]));
    v.into_iter().map(|e| serde_json::from_value(e).unwrap()).collect()
}

fn meta() -> DcastMeta {
    serde_json::from_value(json!({ "createdAt": "2026-12-22T00:00:00Z", "generator": "test", "title": "t",
        "url": "http://x.test/?u=S3CRETZQ-urlq", "viewport": { "w": 800, "h": 600, "dpr": 1.0 }, "colorScheme": "light", "durationMs": 2000 }))
    .unwrap()
}

/// Feeds the recording to `sink` and returns the saved file, redacted as `rec` does at stop.
fn record(mut sink: ArchiveSink) -> Vec<u8> {
    for (i, ev) in events().into_iter().enumerate() {
        sink.on_event(ev);
        if i == 3 {
            sink.on_asset("http://x.test/img.svg", "image/svg+xml", SVG.to_vec());
        }
    }
    let final_frame: FrameSnapshot = serde_json::from_value(page()).unwrap();
    sink.on_end(meta(), Some((0, final_frame)));
    let mut archive = sink.take().unwrap().finalize().unwrap();
    domcast_opt::patch(&mut archive, &rules(), &Default::default()).unwrap();
    archive.encode().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_file_is_the_same_watched_or_not_and_viewers_get_no_secret() {
    let mut opts = StreamOpts::new("127.0.0.1:0".parse().unwrap(), "view".into());
    opts.publish.redact = Some(rules());
    let (live, tap) = LiveStream::new(opts).await.unwrap();
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/?t=view", live.local_addr())).await.unwrap();
    let (_tx, mut rx) = ws.split();
    // Joined before anything is published: the viewer gets every frame.
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let plain = record(ArchiveSink::new());
    let watched = record(ArchiveSink::with_tap(Box::new(tap)));
    assert!(plain == watched, "the saved file depends on whether a stream watched");
    let text = String::from_utf8_lossy(&plain).into_owned();
    assert!(!text.contains("S3CRETZQ"), "the file (JSON is gzipped; checked decoded below)");
    let a = domcast_format::DcastArchive::decode(&plain).unwrap();
    assert!(!serde_json::to_string(&a.doc).unwrap().contains("S3CRETZQ"));
    assert!(a.assets.values().all(|b| !String::from_utf8_lossy(b).contains("S3CRETZQ")));

    let mut seen = String::new();
    let mut ended = false;
    while let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_secs(5), rx.next()).await {
        let tokio_tungstenite::tungstenite::Message::Binary(b) = m else { continue };
        let (ty, _, p) = frame::decode(&b).unwrap();
        if ty == frame::ASSET {
            let (h, bytes) = frame::decode_asset(p).unwrap();
            let mut out = Vec::new();
            match h.enc.as_deref() {
                Some("gzip") => drop(flate2::read::GzDecoder::new(bytes).read_to_end(&mut out)),
                _ => out = bytes.to_vec(),
            }
            seen.push_str(&String::from_utf8_lossy(&out));
        } else {
            seen.push_str(&String::from_utf8_lossy(&frame::json_text(p).unwrap()));
        }
        ended |= ty == frame::END;
        if ended {
            break;
        }
    }
    assert!(ended && seen.contains("[REDACTED]") && seen.contains("<svg"), "the viewer saw the recording: {seen}");
    assert!(seen.contains("hello 1234"), "a value that can't be the secret is not masked");
    // Not the secret, nor any start of it a typed value went through ("S", "S3", ... "S3CRETZQ-").
    for prefix in ["S3", "S3CRETZQ", "S3CRETZQ-"] {
        assert!(!seen.contains(&format!("\"{prefix}\"")), "the viewer got the typed prefix {prefix:?}");
    }
    assert!(!seen.contains("S3CRETZQ"), "the viewer got a secret: {seen}");
}
