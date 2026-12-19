//! `verify --browser` fails a recording whose packed font bytes do not load, and only that: the
//! player's first-paint gate loads every declared face, so faces the recording has no bytes for
//! (declared but unused, `local()` system fonts the replaying machine lacks) fail there as they
//! would in any browser without them. That is not a replay error.
#![cfg(feature = "native")]

use domcast_cdp::{CdpRecorder, EphemeralServer, RecordOpts, find_chrome_binary, verify_in_browser};
use std::collections::HashMap;
use std::time::Duration;

const PLAYER: &str = include_str!("../../domcast-cli/assets/player.min.js");

#[tokio::test]
async fn only_packed_font_bytes_that_do_not_load_fail_verify() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping: Chrome not found");
        return;
    }
    let page = r#"<!doctype html><style>
@font-face { font-family: "Broken"; src: url(/broken.woff2) format("woff2"); }
@font-face { font-family: "Unused"; src: url(/unused.woff2) format("woff2"); }
@font-face { font-family: "Nowhere"; src: local("Domcast No Such Font"); }
.a { font-family: "Broken", serif } .c { font-family: "Nowhere", serif }
</style><p class=a>broken bytes</p><p class=c>a system font this machine lacks</p>"#;
    let mut routes = HashMap::new();
    routes.insert("/".to_string(), ("text/html; charset=utf-8".to_string(), page.as_bytes().to_vec()));
    routes.insert("/broken.woff2".to_string(), ("font/woff2".to_string(), b"wOF2 this is not a font at all".repeat(8)));
    let server = EphemeralServer::start(routes).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts { url: Some(format!("{}/", server.base_url)), ..Default::default() }).await.expect("start");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let archive = recorder.stop().await.expect("stop");
    server.shutdown();
    assert!(archive.doc.assets.values().any(|a| a.orig_url.as_deref().is_some_and(|u| u.ends_with("/broken.woff2"))), "the broken bytes are packed");

    let report = verify_in_browser(&archive, &archive.encode().unwrap(), PLAYER).await.expect("verify");
    assert_eq!(report.failed_fonts, ["Broken"], "{report:?}");
    assert!(!report.passed);
}

/// `verify --browser` waits for each seek's frame to complete (`seek()` resolution), not a time
/// window, and reports a frame that can't be (REVIEW-V1 M5): an image whose packed bytes don't
/// decode is `unpainted`, with the seek that failed and its node.
#[tokio::test]
async fn images_that_cannot_be_painted_fail_verify() {
    use base64::Engine;
    if find_chrome_binary().is_err() {
        eprintln!("skipping: Chrome not found");
        return;
    }
    let png = base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")
        .unwrap();
    let mut routes = HashMap::new();
    routes.insert("/".to_string(), ("text/html; charset=utf-8".to_string(), b"<!doctype html><img src=/a.png width=40 height=40>".to_vec()));
    routes.insert("/a.png".to_string(), ("image/png".to_string(), png));
    let server = EphemeralServer::start(routes).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts { url: Some(format!("{}/", server.base_url)), ..Default::default() }).await.expect("start");
    tokio::time::sleep(Duration::from_millis(800)).await;
    let archive = recorder.stop().await.expect("stop");
    server.shutdown();
    let good = verify_in_browser(&archive, &archive.encode().unwrap(), PLAYER).await.expect("verify");
    assert!(good.passed && good.unpainted.is_empty(), "{good:?}");

    let mut bad = archive.clone();
    let key = bad.doc.assets.iter().find(|(_, a)| a.mime == "image/png").map(|(k, _)| k.clone()).expect("the image is packed");
    bad.assets.insert(key, b"not a png".repeat(8));
    let report = verify_in_browser(&bad, &bad.encode().unwrap(), PLAYER).await.expect("verify");
    assert!(!report.passed, "{report:?}");
    assert!(report.unpainted.iter().any(|u| u.contains("could not be shown")), "{report:?}");
}
