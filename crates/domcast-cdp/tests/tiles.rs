//! Pixel-tile fidelity harness (Chrome + ffmpeg; opt-in):
//!
//! ```sh
//! DOMCAST_TILES=1 CHROME_NO_SANDBOX=1 cargo test -p domcast-cdp --release --test tiles -- --nocapture
//! DOMCAST_TILES_PAGES=canvas2d,webgl ...   # subset
//! ```
//!
//! For each fixture page (`tests/fixtures/tiles`) it records ~6 s. At three instants it freezes
//! the live page (drawing held, videos paused), takes a live screenshot, and marks the
//! timeline. Then it replays the file in a separate headless Chrome with `player.min.js`, which
//! lazy-loads `media.min.js` from next to itself. It seeks to each mark, then back to the first
//! (a backward seek restarts decoding from a key frame), and compares the pixel-element regions
//! by SSIM. Writes `target/tiles/<page>.{dcast,live-N.png,replay-N.png,side-N.png}` and
//! `summary.md`.
//!
//! The real-src `<video>` page checks the player's synced-media side. Its `media` events are
//! injected from the harness's own observations of the element until the recorder emits them.
#![cfg(feature = "tiles")]

use base64::Engine;
use domcast_cdp::{CdpClient, CdpRecorder, ChromeLaunchOpts, EphemeralServer, RecordOpts, fetch_json_list, launch_chrome};
use domcast_format::{DcastArchive, DcastEvent, EventPayload, MediaEvent, MediaKind};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

const PLAYER_MIN_JS: &str = include_str!("../../domcast-cli/assets/player.min.js");
const MEDIA_MIN_JS: &str = include_str!("../../domcast-cli/assets/media.min.js");
const W: u32 = 800;
const H: u32 = 600;
const SNAPS: usize = 3;

struct Page {
    name: &'static str,
    dpr: f64,
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tiles")
}

fn ffmpeg(out: &Path) {
    let clip = out.join("clip.mp4");
    if !clip.exists() {
        let src = ["-f", "lavfi", "-i", "testsrc2=size=480x270:rate=30:duration=6"];
        let enc = ["-c:v", "libx264", "-profile:v", "baseline", "-level", "3.0", "-pix_fmt", "yuv420p", "-g", "30"];
        let run = |extra: &[&str], path: &Path| {
            let st = std::process::Command::new("ffmpeg")
                .args(["-y", "-loglevel", "error"])
                .args(src)
                .args(enc)
                .args(extra)
                .arg(path)
                .status()
                .expect("ffmpeg");
            assert!(st.success());
        };
        run(&["-movflags", "+faststart"], &clip);
        run(&["-movflags", "frag_keyframe+empty_moov+default_base_moof"], &out.join("clip_frag.mp4"));
    }
}

fn routes(out: &Path) -> HashMap<String, (String, Vec<u8>)> {
    let mut r = HashMap::new();
    for entry in std::fs::read_dir(fixtures()).unwrap() {
        let p = entry.unwrap().path();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        r.insert(format!("/{name}"), ("text/html; charset=utf-8".to_string(), std::fs::read(&p).unwrap()));
    }
    for f in ["clip.mp4", "clip_frag.mp4"] {
        r.insert(format!("/{f}"), ("video/mp4".to_string(), std::fs::read(out.join(f)).unwrap()));
    }
    r
}

async fn eval(c: &CdpClient, expr: &str) -> Value {
    c.eval_json(None, expr, true, Duration::from_secs(30)).await.unwrap_or(Value::Null)
}

async fn screenshot(c: &CdpClient, path: &Path) {
    let shot = c
        .call_with_timeout(None, "Page.captureScreenshot", json!({ "format": "png" }), Duration::from_secs(30))
        .await
        .unwrap();
    let png = base64::engine::general_purpose::STANDARD.decode(shot["data"].as_str().unwrap()).unwrap();
    std::fs::write(path, png).unwrap();
}

/// Content boxes (CSS px) of the page's canvases and videos.
const RECTS_JS: &str = r#"[...document.querySelectorAll('canvas,video')].map(e => {
  const r = e.getBoundingClientRect(), s = getComputedStyle(e);
  const l = e.clientLeft + parseFloat(s.paddingLeft), t = e.clientTop + parseFloat(s.paddingTop);
  return [r.left + l, r.top + t, e.clientWidth - parseFloat(s.paddingLeft) - parseFloat(s.paddingRight),
          e.clientHeight - parseFloat(s.paddingTop) - parseFloat(s.paddingBottom)];
})"#;

type Rect = [f64; 4];

fn crop(path: &Path, r: Rect, dpr: f64) -> image::RgbaImage {
    let img = image::open(path).unwrap().to_rgba8();
    let (x, y) = ((r[0] * dpr).round() as u32, (r[1] * dpr).round() as u32);
    let w = ((r[2] * dpr).round() as u32).min(img.width() - x);
    let h = ((r[3] * dpr).round() as u32).min(img.height() - y);
    image::imageops::crop_imm(&img, x, y, w, h).to_image()
}

/// Mean SSIM over 8x8 windows of the luma channel (1.0 = identical).
fn ssim(a: &image::RgbaImage, b: &image::RgbaImage) -> f64 {
    let luma = |p: &image::Rgba<u8>| 0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64;
    let (w, h) = (a.width().min(b.width()), a.height().min(b.height()));
    let (c1, c2) = ((0.01f64 * 255.0).powi(2), (0.03f64 * 255.0).powi(2));
    let (mut total, mut n) = (0.0, 0.0);
    for by in (0..h.saturating_sub(7)).step_by(8) {
        for bx in (0..w.saturating_sub(7)).step_by(8) {
            let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for y in by..by + 8 {
                for x in bx..bx + 8 {
                    let (pa, pb) = (luma(a.get_pixel(x, y)), luma(b.get_pixel(x, y)));
                    sa += pa;
                    sb += pb;
                    saa += pa * pa;
                    sbb += pb * pb;
                    sab += pa * pb;
                }
            }
            let k = 64.0;
            let (ma, mb) = (sa / k, sb / k);
            let (va, vb, cov) = (saa / k - ma * ma, sbb / k - mb * mb, sab / k - ma * mb);
            total += ((2.0 * ma * mb + c1) * (2.0 * cov + c2)) / ((ma * ma + mb * mb + c1) * (va + vb + c2));
            n += 1.0;
        }
    }
    if n == 0.0 { 1.0 } else { total / n }
}

fn side_by_side(imgs: &[image::RgbaImage], out: &Path) {
    let gap = 12;
    let w: u32 = imgs.iter().map(|i| i.width()).sum::<u32>() + gap * (imgs.len() as u32 - 1);
    let h = imgs.iter().map(|i| i.height()).max().unwrap();
    let mut canvas = image::RgbaImage::from_pixel(w, h, image::Rgba([255, 0, 255, 255]));
    let mut x = 0;
    for img in imgs {
        image::imageops::overlay(&mut canvas, img, x as i64, 0);
        x += img.width() + gap;
    }
    canvas.save(out).unwrap();
}

struct Snap {
    t: u64,
    live: PathBuf,
    rects: Vec<Rect>,
}

struct PageResult {
    name: String,
    dpr: f64,
    ssim: Vec<Vec<f64>>,
    tiles: BTreeMap<u32, (usize, usize, usize)>,
    duration_ms: u64,
    cpu_ms: f64,
    file_bytes: usize,
    drm: bool,
    media_events: usize,
}

async fn run_page(page: &Page, out: &Path) -> PageResult {
    let server = EphemeralServer::start(routes(out)).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/{}.html", server.base_url, page.name)),
        viewport_w: W,
        viewport_h: H,
        dpr: page.dpr,
        ..Default::default()
    })
    .await
    .expect("start recorder");
    let port = recorder.debug_port().unwrap();
    let target = recorder.target_id().unwrap().to_string();
    let ws = fetch_json_list(&format!("http://127.0.0.1:{port}"))
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.id == target)
        .and_then(|t| t.web_socket_debugger_url)
        .unwrap();
    let user = CdpClient::connect(&ws).await.unwrap();
    // Same metrics as the recorder's session (overrides are per session; screenshots of this
    // session would otherwise be taken at DPR 1).
    user.call(
        "Emulation.setDeviceMetricsOverride",
        json!({ "width": W, "height": H, "deviceScaleFactor": page.dpr, "mobile": false }),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let real_src = page.name == "video";
    // Just after pause() a video can show a frame up to one frame ahead of `currentTime`.
    // Seeking the paused video to its own `currentTime` makes the shown frame exactly the one
    // at `currentTime`, the state the player reproduces.
    let video_state = "(() => { const v = document.querySelector('video'); return v ? [v.currentTime, v.paused] : null })()";
    let mut injected: Vec<DcastEvent> = Vec::new();
    let mut snaps = Vec::new();
    for i in 0..SNAPS {
        let rects: Vec<Rect> = serde_json::from_value(eval(&user, RECTS_JS).await).unwrap_or_default();
        // Freeze: the fixtures stop drawing while `__hold` is set; videos pause.
        eval(&user, "window.__hold = true; document.querySelectorAll('video').forEach(v => v.pause()); true").await;
        if real_src {
            eval(&user, "new Promise(r => { const v = document.querySelector('video'); v.addEventListener('seeked', () => r(true), { once: true }); v.currentTime = v.currentTime; })").await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let live = out.join(format!("{}@{}.live-{i}.png", page.name, page.dpr));
        screenshot(&user, &live).await;
        let t = recorder.mark(&format!("snap-{i}"), None, None, None).await.unwrap();
        eval(&user, "window.__hold = false; true").await;
        if real_src {
            let st = eval(&user, video_state).await;
            let ct = st[0].as_f64().unwrap_or(0.0);
            injected.push(media_ev(t, MediaKind::Pause, ct, true));
            eval(&user, "document.querySelector('video').play(); true").await;
            let st = eval(&user, video_state).await;
            injected.push(media_ev(t + 1, MediaKind::Play, st[0].as_f64().unwrap_or(ct), false));
        } else {
            eval(&user, "document.querySelectorAll('video').forEach(v => v.play().catch(() => {})); true").await;
        }
        snaps.push(Snap { t, live, rects });
        tokio::time::sleep(Duration::from_millis(1300)).await;
    }
    let (mut archive, report) = recorder.stop_with_report().await.expect("stop");
    server.shutdown();
    if real_src {
        inject_media(&mut archive, injected, out);
    }
    let doc = &archive.doc;
    let duration_ms = doc.meta.duration_ms.max(1);
    let mut tiles: BTreeMap<u32, (usize, usize, usize)> = BTreeMap::new();
    let mut drm = false;
    for e in &doc.events {
        if let EventPayload::Tile(t) = &e.payload {
            drm |= t.drm;
            let s = tiles.entry(t.id).or_default();
            s.0 += 1;
            s.1 += usize::from(t.key);
            s.2 += t.a.as_ref().and_then(|a| doc.assets.get(a)).map(|a| a.len as usize).unwrap_or(0);
        }
    }
    let media_events = doc.events.iter().filter(|e| matches!(e.payload, EventPayload::Media(_))).count();
    let bytes = archive.encode().unwrap();
    std::fs::write(out.join(format!("{}@{}.dcast", page.name, page.dpr)), &bytes).unwrap();

    // Replay at the same viewport and DPR; media.min.js is fetched lazily from next to the player.
    let html = format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><link rel="icon" href="data:,"><style>
html, body {{ margin: 0; padding: 0; width: {W}px; height: {H}px; overflow: hidden; background: #f0f; }}
#mount {{ width: {W}px; height: {H}px; }}
</style><script src="/player.min.js"></script></head><body><div id="mount"></div><script>
(async () => {{
  window.__p = await window.domcast.createPlayer(document.getElementById('mount'), {{ src: '/r.dcast', fit: 'none' }});
}})();
</script></body></html>"#
    );
    let mut r = HashMap::new();
    r.insert("/".to_string(), ("text/html; charset=utf-8".to_string(), html.into_bytes()));
    r.insert("/player.min.js".to_string(), ("application/javascript".to_string(), PLAYER_MIN_JS.as_bytes().to_vec()));
    r.insert("/media.min.js".to_string(), ("application/javascript".to_string(), MEDIA_MIN_JS.as_bytes().to_vec()));
    r.insert("/r.dcast".to_string(), ("application/octet-stream".to_string(), bytes.clone()));
    let replay_server = EphemeralServer::start(r).await.unwrap();
    // The replay browser renders at the page's DPR natively, as the recorder's does.
    let chrome = launch_chrome(&ChromeLaunchOpts {
        viewport_w: W,
        viewport_h: H,
        extra_args: vec![format!("--force-device-scale-factor={}", page.dpr)],
        ..Default::default()
    })
    .await
    .unwrap();
    let tab = chrome.page_targets().await.unwrap().into_iter().find(|t| t.target_type == "page").unwrap();
    let rc = CdpClient::connect(tab.web_socket_debugger_url.as_deref().unwrap()).await.unwrap();
    rc.call(
        "Emulation.setDeviceMetricsOverride",
        json!({ "width": W, "height": H, "deviceScaleFactor": page.dpr, "mobile": false }),
    )
    .await
    .unwrap();
    rc.call("Page.navigate", json!({ "url": format!("{}/", replay_server.base_url) })).await.unwrap();
    let seek = |ms: u64| {
        format!(
            "(async () => {{ for (let i = 0; i < 200 && !window.__p; i++) await new Promise(r => setTimeout(r, 50)); \
             await window.__p.seek({ms}); await new Promise(r => setTimeout(r, 400)); return !!window.domcastMedia; }})()"
        )
    };
    let mut ssims = Vec::new();
    let order: Vec<usize> = (0..SNAPS).chain([0]).collect();
    for (n, &i) in order.iter().enumerate() {
        let s = &snaps[i];
        let lazy = eval(&rc, &seek(s.t)).await;
        assert_eq!(lazy, json!(true), "media.min.js lazily loaded");
        let replay = out.join(format!("{}@{}.replay-{n}.png", page.name, page.dpr));
        screenshot(&rc, &replay).await;
        let mut row = Vec::new();
        let mut crops = Vec::new();
        for r in &s.rects {
            let (a, b) = (crop(&s.live, *r, page.dpr), crop(&replay, *r, page.dpr));
            row.push(ssim(&a, &b));
            crops.push(a);
            crops.push(b);
        }
        if !crops.is_empty() {
            side_by_side(&crops, &out.join(format!("{}@{}.side-{n}.png", page.name, page.dpr)));
        }
        ssims.push(row);
    }
    chrome.shutdown().await;
    replay_server.shutdown();
    PageResult {
        name: page.name.to_string(),
        dpr: page.dpr,
        ssim: ssims,
        tiles,
        duration_ms,
        cpu_ms: report.tile_cpu_us as f64 / 1000.0,
        file_bytes: bytes.len(),
        drm,
        media_events,
    }
}

fn media_ev(t: u64, k: MediaKind, ct: f64, p: bool) -> DcastEvent {
    // Node id is filled in by `inject_media` (the recorded <video>).
    DcastEvent::new(t, EventPayload::Media(MediaEvent { epoch: 0, id: 0, k, ct, p, r: 1.0, vol: None, muted: Some(true), extra: Default::default() }))
}

/// Stand-in for the recorder's media capture: the observed states as `media` events, and the
/// mp4 bytes packed if the engine did not capture them.
fn inject_media(archive: &mut DcastArchive, mut evs: Vec<DcastEvent>, out: &Path) {
    let doc = &archive.doc;
    let kf = doc.events.iter().find_map(|e| match &e.payload {
        EventPayload::Kf(k) => Some(k.frame.tree.clone()),
        _ => None,
    });
    fn find_video(n: &domcast_format::DomNode) -> Option<(u32, Option<String>)> {
        match n {
            domcast_format::DomNode::Element { id, tag, attrs, children, .. } => {
                if tag == "video" {
                    return Some((*id, attrs.get("src").cloned()));
                }
                children.iter().find_map(find_video)
            }
            domcast_format::DomNode::ShadowRoot { children, .. } => children.iter().find_map(find_video),
            _ => None,
        }
    }
    let (id, src) = kf.as_ref().and_then(find_video).expect("recorded <video>");
    eprintln!("video n{id} src in file: {src:?}");
    let packed = src.as_deref().and_then(|s| s.strip_prefix("dcast://a/")).is_some_and(|h| doc.assets.contains_key(h));
    if !packed {
        let hash = archive.add_asset(std::fs::read(out.join("clip.mp4")).unwrap(), "video/mp4", None::<String>);
        let url = format!("dcast://a/{hash}");
        for e in archive.doc.events.iter_mut() {
            if let EventPayload::Kf(k) = &mut e.payload {
                set_src(&mut k.frame.tree, id, &url);
            }
        }
        eprintln!("video bytes not packed by the engine: injected {url}");
    }
    for e in evs.iter_mut() {
        if let EventPayload::Media(m) = &mut e.payload {
            m.id = id;
        }
    }
    evs.insert(0, DcastEvent::new(0, EventPayload::Media(MediaEvent { epoch: 0, id, k: MediaKind::Time, ct: 0.0, p: false, r: 1.0, vol: None, muted: Some(true), extra: Default::default() })));
    archive.doc.events.extend(evs);
    archive.doc.events.sort_by_key(|e| e.t);
    archive.rebuild_asset_offsets().unwrap();
}

fn set_src(n: &mut domcast_format::DomNode, id: u32, url: &str) {
    match n {
        domcast_format::DomNode::Element { id: nid, attrs, children, .. } => {
            if *nid == id {
                attrs.insert("src".into(), url.into());
            }
            for c in children {
                set_src(c, id, url);
            }
        }
        domcast_format::DomNode::ShadowRoot { children, .. } => {
            for c in children {
                set_src(c, id, url);
            }
        }
        _ => {}
    }
}

#[tokio::test]
async fn tile_fidelity() {
    if std::env::var("DOMCAST_TILES").is_err() {
        eprintln!("skipping tile harness (set DOMCAST_TILES=1)");
        return;
    }
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tiles");
    std::fs::create_dir_all(&out).unwrap();
    ffmpeg(&out);
    let all = [
        Page { name: "canvas2d", dpr: 1.0 },
        Page { name: "canvas2d", dpr: 2.0 },
        Page { name: "webgl", dpr: 1.0 },
        Page { name: "video", dpr: 1.0 },
        Page { name: "mse", dpr: 1.0 },
        Page { name: "drm", dpr: 1.0 },
    ];
    let only = std::env::var("DOMCAST_TILES_PAGES").ok();
    let mut md = String::from("| page | dpr | SSIM per region at marks (last = backward re-seek) | tiles: frames/keys/bytes | bytes/s per tile | tile CPU | file |\n|---|---|---|---|---|---|---|\n");
    let mut failures = Vec::new();
    for p in all.iter().filter(|p| only.as_deref().is_none_or(|o| o.split(',').any(|n| n == p.name))) {
        let r = run_page(p, &out).await;
        let ssim_s: Vec<String> = r.ssim.iter().map(|row| row.iter().map(|s| format!("{s:.4}")).collect::<Vec<_>>().join("/")).collect();
        let tiles_s: Vec<String> = r.tiles.iter().map(|(id, (f, k, b))| format!("n{id}: {f}/{k}/{b}")).collect();
        let rate_s: Vec<String> = r.tiles.values().map(|(_, _, b)| format!("{:.1} KB/s", *b as f64 / r.duration_ms as f64)).collect();
        let line = format!(
            "| {} | {} | {} | {} | {} | {:.0} ms over {:.1} s ({:.1}%) | {} KB{}{} |\n",
            r.name,
            r.dpr,
            ssim_s.join(" · "),
            tiles_s.join(", "),
            rate_s.join(", "),
            r.cpu_ms,
            r.duration_ms as f64 / 1000.0,
            r.cpu_ms / r.duration_ms as f64 * 100.0,
            r.file_bytes / 1024,
            if r.drm { ", DRM placeholder" } else { "" },
            if r.media_events > 0 { format!(", {} media events", r.media_events) } else { String::new() },
        );
        eprint!("{line}");
        md.push_str(&line);
        if !r.drm {
            for (n, row) in r.ssim.iter().enumerate() {
                for s in row {
                    if *s < 0.98 {
                        failures.push(format!("{} dpr{} snap {n}: SSIM {s:.4}", r.name, r.dpr));
                    }
                }
            }
        }
    }
    std::fs::write(out.join("summary.md"), &md).unwrap();
    eprintln!("\n{md}");
    assert!(failures.is_empty(), "regions below SSIM 0.98: {failures:?}");
}
