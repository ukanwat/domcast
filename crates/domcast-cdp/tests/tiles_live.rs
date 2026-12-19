//! Live pixel tiles against real Chrome (skipped without it): a playing picture keeps coming at
//! the compositor's rate whatever the page does to its scrollbars.
#![cfg(all(feature = "native", feature = "tiles"))]

use domcast_cdp::{CdpRecorder, EphemeralServer, RecordOpts, find_chrome_binary};
use domcast_format::EventPayload;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

/// Commons' video dialog (the black video of the 23 Dec scorecard): the page keeps
/// `scrollbar-gutter: stable` on its root and the dialog sets `overflow: hidden` on the body.
/// The tile capture read the window as the document's `clientWidth` plus a scrollbar width,
/// 1295 px for a 1280 px window, took every frame for a downscaled one and sent it through a
/// full-page screenshot: about one picture every 2 s while the video played. The frames of a
/// playing picture must keep coming at the compositor's rate.
#[tokio::test(flavor = "multi_thread")]
async fn a_dialog_that_hides_the_scrollbar_keeps_live_tiles_at_frame_rate() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping: no Chrome");
        return;
    }
    let page = r##"<!doctype html><html style="scrollbar-gutter:stable"><head><title>dialog</title></head>
<body style="margin:0;height:4000px">
<div id="dlg" style="position:fixed;left:100px;top:80px;width:640px;height:360px">
<canvas id="c" width="640" height="360" style="display:block;width:640px;height:360px"></canvas></div>
<script>
const x = document.getElementById("c").getContext("2d");
const draw = () => { const t = performance.now() / 1000; x.fillStyle = "#123"; x.fillRect(0, 0, 640, 360);
  x.fillStyle = "#e63946"; x.fillRect(40 + 260 * (1 + Math.sin(t * 3)), 150, 60, 60); requestAnimationFrame(draw); };
draw();
// The dialog opens: the page under it stops scrolling.
setTimeout(() => { document.body.style.overflow = "hidden"; }, 800);
</script></body></html>"##;
    let routes: HashMap<String, (String, Vec<u8>)> = [("/".to_string(), ("text/html; charset=utf-8".to_string(), page.as_bytes().to_vec()))].into();
    let server = EphemeralServer::start(routes).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", server.base_url)),
        viewport_w: 1280,
        viewport_h: 800,
        canvas_fps: 0,
        read_pacing: domcast_cdp::ReadPacing::INTERACTIVE,
        // Live: real-time tracks at a fixed budget (no viewer to measure a link).
        tile_budget: Some(Arc::new(AtomicU64::new(4_000_000))),
        ..Default::default()
    })
    .await
    .expect("start");
    tokio::time::sleep(Duration::from_millis(4500)).await;
    let (archive, report) = recorder.stop_with_report().await.expect("stop");
    let mut tiles: Vec<u64> = archive.doc.events.iter().filter(|e| matches!(e.payload, EventPayload::Tile(_))).map(|e| e.t).collect();
    tiles.sort_unstable();
    let end = archive.doc.events.iter().map(|e| e.t).max().unwrap_or(0);
    // The last 2.5 s, well after the dialog opened.
    let recent = tiles.iter().filter(|&&t| t + 2500 >= end).count();
    eprintln!("tile frames: {} in all, {recent} in the last 2.5 s (end {end} ms); tile CPU {} ms", tiles.len(), report.tile_cpu_us / 1000);
    assert!(recent >= 25, "tiles stalled after the page hid its scrollbar: {recent} frames in 2.5 s");
}
