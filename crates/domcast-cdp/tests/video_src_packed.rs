//! A `<video src>` with a fetchable file is recorded as that file (packed bytes + `media`
//! events), never as pixel tiles, on every run. The browser sets `currentSrc` a moment after the
//! element is inserted; a state read landing before that used to take the video for pixels
//! (listed `opaque`, tiles captured) in about half of the runs.
#![cfg(feature = "native")]

use domcast_cdp::{CdpRecorder, EphemeralServer, RecordOpts, find_chrome_binary};
use domcast_format::{DomNode, EventPayload};
use std::collections::HashMap;
use std::time::Duration;

const RUNS: usize = 10;

fn find_video(n: &DomNode) -> Option<(u32, Option<String>)> {
    match n {
        DomNode::Element { id, tag, attrs, children, .. } => {
            if tag == "video" {
                return Some((*id, attrs.get("src").cloned()));
            }
            children.iter().find_map(find_video)
        }
        DomNode::ShadowRoot { children, .. } => children.iter().find_map(find_video),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn video_src_is_the_packed_file_every_time() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping: Chrome not found");
        return;
    }
    let clip = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/media/small.webm")).unwrap();
    let page = r#"<!doctype html><style>body{margin:0}video{display:block;width:320px;height:180px}</style>
<video src="small.webm" muted autoplay loop playsinline></video>"#;
    let mut routes = HashMap::new();
    routes.insert("/".to_string(), ("text/html; charset=utf-8".to_string(), page.as_bytes().to_vec()));
    routes.insert("/small.webm".to_string(), ("video/webm".to_string(), clip.clone()));
    let server = EphemeralServer::start(routes).await.unwrap();
    let mut bad = Vec::new();
    for run in 0..RUNS {
        let recorder = CdpRecorder::start(RecordOpts { url: Some(format!("{}/", server.base_url)), ..Default::default() }).await.expect("start");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let archive = recorder.stop().await.expect("stop");
        let doc = &archive.doc;
        let kfs: Vec<_> = doc.events.iter().filter_map(|e| match &e.payload {
            EventPayload::Kf(k) => Some(k),
            _ => None,
        }).collect();
        let (id, src) = kfs.first().and_then(|k| find_video(&k.frame.tree)).expect("recorded <video>");
        let packed = src.as_deref().and_then(|s| s.strip_prefix("dcast://a/")).and_then(|h| doc.assets.get(h)).is_some_and(|a| a.orig_url.as_deref().is_some_and(|u| u.ends_with("/small.webm")) && a.len as usize == clip.len());
        let opaque = kfs.iter().any(|k| k.frame.opaque.contains(&id));
        let tiles = doc.events.iter().filter(|e| matches!(&e.payload, EventPayload::Tile(t) if t.id == id)).count();
        let media = doc.events.iter().filter(|e| matches!(&e.payload, EventPayload::Media(m) if m.id == id)).count();
        eprintln!("run {run}: src {src:?} packed {packed}, opaque {opaque}, tile events {tiles}, media events {media}");
        if !packed || opaque || tiles > 0 || media == 0 {
            bad.push(run);
        }
    }
    server.shutdown();
    assert!(bad.is_empty(), "runs {bad:?} of {RUNS} did not record the <video src> as its packed file alone");
}
