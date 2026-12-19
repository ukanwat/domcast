//! Size regression: a fixed local page recorded in headless Chrome must stay under a byte
//! budget, hold exactly the assets its timeline references, and `opt` must return a file no
//! bigger than its input that replays to the same pixels. Skipped when Chrome is missing; set
//! `CHROME_NO_SANDBOX=1` where Chrome's own sandbox cannot start.
#![cfg(feature = "native")]

use domcast_cdp::{
    CdpClient, CdpRecorder, ChromeLaunchOpts, EphemeralServer, RecordOpts, find_chrome_binary, launch_chrome,
};
use domcast_format::{DcastArchive, EventPayload, verify_invariants};
use domcast_opt::{OptimizeOpts, collect_referenced_assets, optimize_no_bigger};
use serde_json::json;
use std::collections::HashMap;
use std::time::Duration;

const PLAYER_MIN_JS: &str = include_str!("../../domcast-cli/assets/player.min.js");

/// Measured 2026-12-22 (fix/size): 12,764 B. The budget leaves ~15% for engine changes that
/// add state. A writer that keeps unreferenced bytes (the linked sheet's network body) writes
/// 23,640 B; one that repeats stylesheet text per keyframe, more still.
const BUDGET: usize = 14_700;

/// A page with what made real recordings big: a large linked stylesheet whose network body
/// (relative `url()`s) differs from the sheet text the engine reads, a `<style>` with a
/// `data:` image, an image, and a DOM that changes for ~11 s (so the engine writes periodic
/// keyframes, each of which used to repeat every stylesheet's text).
fn site() -> HashMap<String, (String, Vec<u8>)> {
    let png = vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
        0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
        0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
        0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
        0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    // ~60 KB of varied rules (a utility-CSS shape), deterministic.
    let mut css = String::from("body{margin:0;font:16px/1.4 sans-serif;color:#111}.hero{background:url(img/dot.png)}\n");
    for i in 0..900u32 {
        css.push_str(&format!(
            ".u{i}{{padding:{}px {}px;margin-top:{}rem;color:#{:06x};border-radius:{}px}}\n",
            i % 17,
            i % 23,
            (i % 7) as f32 / 4.0,
            (i.wrapping_mul(2_654_435_761)) & 0xff_ffff,
            i % 9
        ));
    }
    let page = r##"<!doctype html><html><head><meta charset="utf-8"><title>Size fixture</title>
<link rel="stylesheet" href="/css/app.css">
<style>.badge{width:24px;height:24px;background:url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 8 8'%3E%3Ccircle cx='4' cy='4' r='4' fill='%232563eb'/%3E%3C/svg%3E")}</style>
</head><body><div class="hero u1 u2"><img src="/logo.png" width="32" height="32"><span class="badge"></span>
<h1 class="u3">Size budget</h1></div><ol id="list" class="u4"></ol>
<script>
  let n = 0;
  const tick = () => {
    const li = document.createElement('li');
    li.className = 'u' + (n * 37 % 900);
    li.textContent = 'Row ' + n + ': ' + 'lorem ipsum dolor sit amet '.repeat(1 + n % 3);
    document.getElementById('list').appendChild(li);
    if (++n < 40) setTimeout(tick, 280);
  };
  tick();
</script></body></html>"##;
    let mut routes = HashMap::new();
    routes.insert("/".into(), ("text/html; charset=utf-8".into(), page.as_bytes().to_vec()));
    routes.insert("/css/app.css".into(), ("text/css".into(), css.into_bytes()));
    routes.insert("/css/img/dot.png".into(), ("image/png".into(), png.clone()));
    routes.insert("/logo.png".into(), ("image/png".into(), png));
    routes
}

/// Screenshots of `files` replayed by the player at each time in `times` (a fresh player per
/// shot: a cold seek), as RGBA buffers.
async fn shots(files: &[&[u8]], times: &[u64], w: u32, h: u32) -> Vec<Vec<Vec<u8>>> {
    let html = format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><link rel="icon" href="data:,"><style>
html,body{{margin:0;width:{w}px;height:{h}px;overflow:hidden}}#m{{width:{w}px;height:{h}px}}</style>
<script src="/player.min.js"></script></head><body><div id="m"></div><script>
window.shot = async (i, ms) => {{
  if (window.p) window.p.destroy();
  const m = document.getElementById('m'); m.innerHTML = '';
  window.p = await window.domcast.createPlayer(m, {{ src: '/f' + i + '.dcast', fit: 'none' }});
  await window.p.seek(ms);
  await m.querySelector('iframe')?.contentDocument?.fonts?.ready;
  await new Promise((r) => setTimeout(r, 300));
  return true;
}};
</script></body></html>"#
    );
    let mut routes: HashMap<String, (String, Vec<u8>)> = HashMap::new();
    routes.insert("/".into(), ("text/html; charset=utf-8".into(), html.into_bytes()));
    routes.insert("/player.min.js".into(), ("application/javascript".into(), PLAYER_MIN_JS.as_bytes().to_vec()));
    for (i, f) in files.iter().enumerate() {
        routes.insert(format!("/f{i}.dcast"), ("application/octet-stream".into(), f.to_vec()));
    }
    let server = EphemeralServer::start(routes).await.unwrap();
    let chrome = launch_chrome(&ChromeLaunchOpts {
        viewport_w: w,
        viewport_h: h,
        initial_url: Some(format!("{}/", server.base_url)),
        ..Default::default()
    })
    .await
    .unwrap();
    let ws = chrome
        .page_targets()
        .await
        .unwrap()
        .into_iter()
        .find_map(|t| t.web_socket_debugger_url)
        .expect("page target");
    let c = CdpClient::connect(&ws).await.unwrap();
    c.call("Emulation.setDeviceMetricsOverride", json!({ "width": w, "height": h, "deviceScaleFactor": 1, "mobile": false }))
        .await
        .unwrap();
    for _ in 0..50 {
        if c.eval_json(None, "typeof window.shot === 'function'", false, Duration::from_secs(5)).await.ok()
            == Some(json!(true))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut out = Vec::new();
    for i in 0..files.len() {
        let mut per = Vec::new();
        for &t in times {
            c.eval_json(None, &format!("window.shot({i}, {t})"), true, Duration::from_secs(20)).await.unwrap();
            let r = c.call("Page.captureScreenshot", json!({ "format": "png" })).await.unwrap();
            let png = base64_decode(r["data"].as_str().unwrap());
            per.push(image::load_from_memory(&png).unwrap().to_rgba8().into_raw());
        }
        out.push(per);
    }
    server.shutdown();
    out
}

fn base64_decode(s: &str) -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s).unwrap()
}

#[tokio::test]
async fn recording_stays_under_budget_and_opt_never_grows_it() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping size budget test: Chrome binary not found");
        return;
    }
    let server = EphemeralServer::start(site()).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", server.base_url)),
        viewport_w: 800,
        viewport_h: 600,
        // The budget is the recording's own bytes; platform fonts depend on the machine.
        platform_fonts: false,
        ..Default::default()
    })
    .await
    .expect("start recorder");
    tokio::time::sleep(Duration::from_millis(11_500)).await;
    let archive = recorder.stop().await.expect("stop");
    server.shutdown();

    let bytes = archive.encode().unwrap();
    let kfs = archive.doc.events.iter().filter(|e| matches!(e.payload, EventPayload::Kf(_))).count();
    eprintln!("size fixture: {} B, {} keyframes, {} assets", bytes.len(), kfs, archive.doc.assets.len());
    assert!(kfs >= 3, "the fixture must produce periodic keyframes (got {kfs})");
    assert!(bytes.len() <= BUDGET, "recording is {} B, budget {BUDGET} B", bytes.len());

    // Exactly the referenced closure: no asset nothing points at.
    let file = DcastArchive::decode(&bytes).unwrap();
    assert!(verify_invariants(&file).is_empty(), "{:?}", verify_invariants(&file));
    let referenced = collect_referenced_assets(&file.doc);
    let unreferenced: Vec<_> = file.doc.assets.keys().filter(|k| !referenced.contains(*k)).collect();
    assert!(unreferenced.is_empty(), "unreferenced assets in the file: {unreferenced:?}");

    // opt never makes it bigger, and replays to the same pixels.
    let lean = optimize_no_bigger(&file, Some(&bytes), &OptimizeOpts::default()).unwrap();
    assert!(lean.bytes.len() <= bytes.len(), "opt grew the file: {} -> {}", bytes.len(), lean.bytes.len());
    let dur = file.doc.computed_duration_ms();
    let times: Vec<u64> = [0, 20, 45, 70, 100].iter().map(|p| dur * p / 100).collect();
    let s = shots(&[&bytes, &lean.bytes], &times, 800, 600).await;
    for (i, t) in times.iter().enumerate() {
        let (a, b) = (&s[0][i], &s[1][i]);
        let diff = a.chunks(4).zip(b.chunks(4)).filter(|(x, y)| x[..3] != y[..3]).count();
        assert_eq!(diff, 0, "opt output differs from its input at {t} ms ({diff} px)");
        assert!(a.chunks(4).any(|p| p[..3] != a[..3]), "blank replay at {t} ms");
    }
}
