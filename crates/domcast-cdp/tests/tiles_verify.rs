//! Regression (real Chrome, real WebGL): a WebGL canvas and a stats.js-like 2D panel inside an
//! `opacity: 0.9` box record as pixel tiles, replay their pixels, and `verify_in_browser`
//! passes them; it fails a replay that does not show them (missing), and its pixel comparison
//! fails black and stale frames. History: a player without the tiles module replayed WebGL as
//! pure black while verify said ok; then verify wrongly failed the semi-transparent stats panel.
#![cfg(feature = "tiles")]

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

/// A canvas is checked wherever the page has scrolled it at the sampled instant: partly above
/// the viewport, partly under a sticky header, or out of view altogether (its tile keeps the
/// pixels it last showed). The check compared a crop that started at the viewport's edge with
/// the whole tile (SSIM 0.86), and failed an element out of view as not visible. It still fails
/// a replay whose canvas shows nothing, or another frame, in each of those places.
#[tokio::test(flavor = "multi_thread")]
async fn a_scrolled_canvas_is_checked_where_it_can_be_seen() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping: Chrome not found");
        return;
    }
    // The canvas redraws while its scroll offset changes; then it stays there.
    let page = r#"<!doctype html><style>body{margin:0;height:3000px}header{position:sticky;top:0;height:40px;background:#fc0;z-index:2}
canvas{display:block;margin:20px 30px}</style><header>sticky</header><canvas id=c width=400 height=300></canvas>
<script>const x=c.getContext('2d');let n=0;const to=+location.hash.slice(1);
const draw=()=>{x.fillStyle='#123';x.fillRect(0,0,400,300);for(let i=0;i<40;i++){x.fillStyle=`hsl(${(i*47+n*30)%360} 80% 60%)`;x.fillRect((i*53+n*17)%380,(i*31)%290,30,14)}n++};
draw();const go=setInterval(()=>{draw();if(n===8)scrollTo(0,to);if(n===12)clearInterval(go)},120)</script>"#;
    let mut routes = HashMap::new();
    routes.insert("/".to_string(), ("text/html; charset=utf-8".to_string(), page.as_bytes().to_vec()));
    let server = EphemeralServer::start(routes).await.unwrap();
    // 45: under the header; 200: partly above the viewport; 900: gone.
    for to in [45, 200, 900] {
        let recorder = CdpRecorder::start(RecordOpts { url: Some(format!("{}/#{to}", server.base_url)), viewport_w: 500, viewport_h: 500, ..Default::default() }).await.expect("start");
        tokio::time::sleep(Duration::from_millis(2500)).await;
        let archive = recorder.stop().await.expect("stop");
        let bytes = archive.encode().unwrap();
        let shipped = format!("{MEDIA}\n{PLAYER}");
        let good = verify_in_browser(&archive, &bytes, &shipped).await.expect("verify");
        assert!(!good.tile_regions.is_empty(), "scrolled to {to}: {good:?}");
        assert!(good.passed, "scrolled to {to}: {good:?}");
        assert!(good.tile_regions.iter().all(|c| c.ssim.is_some_and(|s| s >= 0.98)), "scrolled to {to}: {:?}", good.tile_regions);

        // Controls: a player that shows no tiles, and one that shows other pixels (each tile
        // mirrored), fail at the last sample.
        let end = |r: &domcast_cdp::BrowserVerifyReport| r.tile_regions.iter().max_by_key(|c| c.t).cloned().unwrap();
        let bad = verify_in_browser(&archive, &bytes, PLAYER).await.expect("verify");
        assert!(!bad.passed && !end(&bad).ok, "scrolled to {to}, no tiles: {:?}", bad.tile_regions);
        let mirrored = format!("{MEDIA}\n{PLAYER}\n{}", r#"(()=>{const make=domcast.createPlayer;domcast.createPlayer=async(...a)=>{const p=await make(...a);const seek=p.seek.bind(p);p.seek=async t=>{const r=await seek(t);
const d=document.querySelector('iframe').contentDocument;const s=d.createElement('style');s.textContent='canvas{transform:scaleX(-1)!important}';d.head.append(s);return r};return p}})()"#);
        let bad = verify_in_browser(&archive, &bytes, &mirrored).await.expect("verify");
        assert!(!bad.passed && !end(&bad).ok && end(&bad).ssim.is_some(), "scrolled to {to}, other pixels: {:?}", bad.tile_regions);
    }
    server.shutdown();
}

/// Pixels are recorded only of what the engine paints: a canvas in a `visibility: hidden` view
/// gives tiles while its view is shown and none before or after (they would show what lies at its
/// place), one in an `opacity: 0` box none at all. The take (it ends in a modal dialog too)
/// verifies: no console error, playback and seek alike, the canvas compared while it is on screen.
#[tokio::test]
async fn a_canvas_gives_tiles_only_while_it_is_painted() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping: Chrome not found");
        return;
    }
    let page = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tiles/views.html")).unwrap();
    let mut routes = HashMap::new();
    routes.insert("/".to_string(), ("text/html; charset=utf-8".to_string(), page));
    let server = EphemeralServer::start(routes).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts { url: Some(format!("{}/", server.base_url)), viewport_w: 480, viewport_h: 320, ..Default::default() }).await.expect("start recorder");
    tokio::time::sleep(Duration::from_millis(4500)).await;
    let archive = recorder.stop().await.expect("stop");
    server.shutdown();

    // When the recorded page showed the view and hid it again: its class writes.
    let shown: Vec<u64> = archive
        .doc
        .events
        .iter()
        .filter(|e| matches!(&e.payload, EventPayload::Mut(m) if m.attr.iter().any(|a| a.1 == "class")))
        .map(|e| e.t)
        .collect();
    assert_eq!(shown.len(), 2, "shown, then hidden: {shown:?}");
    let tiles: Vec<(u64, u32)> = archive.doc.events.iter().filter_map(|e| if let EventPayload::Tile(t) = &e.payload { Some((e.t, t.id)) } else { None }).collect();
    assert!(tiles.len() >= 5, "the canvas is recorded while it is on screen: {tiles:?}");
    assert!(tiles.iter().all(|t| t.1 == tiles[0].1), "the transparent canvas gives none: {tiles:?}");
    // (A frame composited around the change is stamped up to a read's time off it.)
    assert!(tiles.iter().all(|(t, _)| *t + 150 >= shown[0] && *t <= shown[1] + 150), "none while hidden: {shown:?} {tiles:?}");

    let bytes = archive.encode().unwrap();
    let ok = verify_in_browser(&archive, &bytes, &format!("{MEDIA}\n{PLAYER}")).await.expect("verify");
    assert!(ok.passed, "{ok:?}");
    assert!(ok.tile_regions.iter().any(|c| c.ssim.is_some_and(|s| s >= 0.9)), "compared while on screen: {:?}", ok.tile_regions);
}

/// Verify is bounded: a player that never finishes a seek is a reported failure, not a wait, and
/// what was checked before it stays in the report.
#[tokio::test]
async fn verify_reports_a_replay_that_never_finishes() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping: Chrome not found");
        return;
    }
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../domcast-format/tests/fixtures/canvas2d-tiles.dcast")).unwrap();
    let archive = domcast_format::DcastArchive::decode(&bytes).unwrap();
    // Seeks are fine until playback starts; then none resolves.
    let stuck = format!(
        "{MEDIA}\n{PLAYER}\n;(()=>{{const c=window.domcast.createPlayer;window.domcast={{...window.domcast,createPlayer:async(...a)=>{{const p=await c(...a);let on=false;return {{...p,playUntil:(t)=>(on=true,p.playUntil(t)),seek:(t)=>on?new Promise(()=>{{}}):p.seek(t)}}}}}}}})()"
    );
    let t0 = std::time::Instant::now();
    let r = verify_in_browser(&archive, &bytes, &stuck).await.expect("a report, not an error");
    assert!(t0.elapsed() < Duration::from_secs(60), "{:?}", t0.elapsed());
    assert!(!r.passed);
    let last = r.state_checks.last().unwrap();
    assert!(last.path == "seek" && last.mismatches[0].contains("did not get here"), "{last:?}");
    assert!(r.state_checks.iter().filter(|c| c.path == "play").all(|c| c.ok), "playback was checked: {:?}", r.state_checks);
    assert!(r.tile_regions.iter().any(|c| c.ssim.is_some()), "so were the pixels: {:?}", r.tile_regions);
}
