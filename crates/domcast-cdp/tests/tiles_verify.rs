//! Regression (real Chrome, real WebGL): a WebGL canvas and a stats.js-like 2D panel inside an
//! `opacity: 0.9` box record as pixel tiles, replay their pixels, and `verify_in_browser`
//! passes them; it fails a replay that does not show them (missing), and its pixel comparison
//! fails black and stale frames. History: a player without the tiles module replayed WebGL as
//! pure black while verify said ok; then verify wrongly failed the semi-transparent stats panel.
#![cfg(feature = "native")]

use domcast_cdp::{CdpRecorder, EphemeralServer, RecordOpts, find_chrome_binary, verify_in_browser};
use domcast_format::EventPayload;
use std::collections::HashMap;
use std::time::Duration;

const PLAYER: &str = include_str!("../../domcast-cli/assets/player.min.js");
const MEDIA: &str = include_str!("../../domcast-cli/assets/media.min.js");

#[tokio::test]
async fn webgl_tile_replays_its_pixels_and_verify_fails_without_them() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping: Chrome not found");
        return;
    }
    let page = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tiles/panel.html")).unwrap();
    let mut routes = HashMap::new();
    routes.insert("/".to_string(), ("text/html; charset=utf-8".to_string(), page));
    let server = EphemeralServer::start(routes).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", server.base_url)),
        viewport_w: 480,
        viewport_h: 480,
        ..Default::default()
    })
    .await
    .expect("start recorder");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let archive = recorder.stop().await.expect("stop");
    server.shutdown();

    let keys = archive
        .doc
        .events
        .iter()
        .filter(|e| matches!(&e.payload, EventPayload::Tile(t) if t.key && t.codec.as_deref().is_some_and(|c| c.starts_with("vp09."))))
        .count();
    assert!(keys >= 1, "the WebGL canvas is recorded as a VP9 tile");
    let bytes = archive.encode().unwrap();

    // The shipped player (core + tiles module): every sampled region shows its pixels.
    let ok = verify_in_browser(&archive, &bytes, &format!("{MEDIA}\n{PLAYER}")).await.expect("verify");
    assert!(!ok.tile_regions.is_empty(), "tile regions are checked: {ok:?}");
    assert!(ok.passed, "replay shows the recorded WebGL pixels: {:?}", ok.tile_regions);
    assert!(ok.tile_regions.iter().all(|c| c.ssim.is_some_and(|s| s >= 0.95)), "{:?}", ok.tile_regions);
    let ids: std::collections::BTreeSet<u32> = ok.tile_regions.iter().map(|c| c.id).collect();
    assert_eq!(ids.len(), 2, "both the WebGL canvas and the panel (in an opacity box) are checked: {:?}", ok.tile_regions);

    // The comparison itself: an all-black or a stale frame (the WebGL track's first frame vs
    // its last, the cube having turned) does not pass for the recorded one.
    let webgl: Vec<_> = archive
        .doc
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Tile(t) if t.w >= 400 => Some(t.clone()),
            _ => None,
        })
        .collect();
    let frame = |upto: usize| {
        let k = (0..=upto).rev().find(|&k| webgl[k].key).unwrap();
        let run: Vec<&[u8]> = webgl[k..=upto].iter().map(|t| archive.assets[t.a.as_ref().unwrap()].as_slice()).collect();
        domcast_tiles::vp9::decode_rgb(&run).unwrap()
    };
    let (w, h, last) = frame(webgl.len() - 1);
    let (_, _, first) = frame(0);
    assert!(domcast_tiles::compare_region(&last, w, h, &last, w, h).unwrap().ok());
    let stale = domcast_tiles::compare_region(&last, w, h, &first, w, h).unwrap();
    assert!(!stale.ok(), "a stale frame fails: {stale:?}");
    let black = domcast_tiles::compare_region(&last, w, h, &vec![0; last.len()], w, h).unwrap();
    assert!(!black.ok(), "a black frame fails: {black:?}");

    // A player that cannot show tiles (here: the core without media.min.js) must fail, both
    // loudly (console error) and by pixels.
    let bad = verify_in_browser(&archive, &bytes, PLAYER).await.expect("verify");
    assert!(!bad.passed);
    assert!(bad.tile_regions.iter().any(|c| !c.ok), "pixel check catches the empty canvas: {:?}", bad.tile_regions);
    assert!(bad.console_errors.iter().any(|e| e.contains("media.min.js")), "{:?}", bad.console_errors);
}
