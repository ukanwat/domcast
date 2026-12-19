//! Real-site fidelity harness (network + Chrome; opt-in):
//!
//! ```sh
//! DOMCAST_LIVE_SITES=1 CHROME_NO_SANDBOX=1 cargo test -p domcast-cdp --release --test live_sites -- --nocapture
//! DOMCAST_SITES="hn=https://news.ycombinator.com/,dark=https://react.dev/:dark" ...   # custom list
//! ```
//!
//! For each site it records 5 s (with a real mouse-wheel scroll), then compares the live page
//! at the end with the replay at the same moment using the same engine-level measures on both
//! sides: element count (`DOM.getDocument(pierce)`, sanitizer-dropped tags excluded) and
//! rendered words (`DOMSnapshot` layout text). Both must be >= 98%. The replay at t=0 must
//! already show the loaded page (>= 90% of the live words). Writes
//! `target/fidelity/<site>.{dcast,live.png,t0.png,end.png,side.png}` and `summary.md`.
#![cfg(feature = "native")]

use domcast_cdp::{
    CdpClient, CdpRecorder, ChromeLaunchOpts, EphemeralServer, RecordOpts, fetch_json_list, launch_chrome,
};
use domcast_format::ColorScheme;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

const PLAYER_MIN_JS: &str = include_str!("../../domcast-cli/assets/player.min.js");
const W: u32 = 1280;
const H: u32 = 800;
const MIN_RATIO: f64 = 0.98;
const MIN_T0_RATIO: f64 = 0.90;
const SANITIZED: &[&str] = &["script", "noscript", "object", "embed", "applet", "base", "frame", "frameset"];

struct Site {
    name: String,
    url: String,
    scheme: ColorScheme,
}

fn sites() -> Vec<Site> {
    let spec = std::env::var("DOMCAST_SITES").unwrap_or_else(|_| {
        [
            "hn=https://news.ycombinator.com/",
            "mdn=https://developer.mozilla.org/en-US/docs/Web/API/ShadowRoot",
            "github=https://github.com/ukanwat",
            "react=https://react.dev/learn",
            "tailwind=https://tailwindcss.com/docs/installation/using-vite",
            "shoelace=https://shoelace.style/components/button",
            "react-dark=https://react.dev/:dark",
        ]
        .join(",")
    });
    spec.split(',')
        .filter_map(|s| {
            let (name, rest) = s.split_once('=')?;
            let (url, scheme) = match rest.strip_suffix(":dark") {
                Some(u) => (u, ColorScheme::Dark),
                None => (rest, ColorScheme::Light),
            };
            Some(Site { name: name.into(), url: url.into(), scheme })
        })
        .collect()
}

#[derive(Debug, Default)]
struct Metrics {
    elements: usize,
    words: HashMap<String, usize>,
}

impl Metrics {
    fn word_count(&self) -> usize {
        self.words.values().sum()
    }
    /// Share of `reference` words (multiset) also present here.
    fn word_overlap(&self, reference: &Metrics) -> f64 {
        let total = reference.word_count();
        if total == 0 {
            return 1.0;
        }
        let common: usize = reference.words.iter().map(|(w, n)| (*n).min(*self.words.get(w).unwrap_or(&0))).sum();
        common as f64 / total as f64
    }
}

fn count_elements(n: &Value) -> usize {
    let mut c = 0;
    if n["nodeType"].as_u64() == Some(1) {
        let tag = n["localName"].as_str().unwrap_or("").to_ascii_lowercase();
        if SANITIZED.contains(&tag.as_str()) {
            return 0;
        }
        let attrs: Vec<&str> = n["attributes"].as_array().map(|a| a.iter().filter_map(|v| v.as_str()).collect()).unwrap_or_default();
        // Player-owned elements in the replay document are not page content.
        if attrs.iter().step_by(2).any(|k| k.starts_with("data-dc-")) {
            return 0;
        }
        let is_policy_meta = tag == "meta"
            && attrs.chunks(2).any(|kv| {
                kv[0].eq_ignore_ascii_case("http-equiv")
                    && kv.get(1).is_some_and(|v| {
                        let v = v.to_ascii_lowercase();
                        v == "refresh" || v == "content-security-policy"
                    })
            });
        if !is_policy_meta {
            c += 1;
        }
    }
    for c2 in n["children"].as_array().into_iter().flatten() {
        c += count_elements(c2);
    }
    for s in n["shadowRoots"].as_array().into_iter().flatten() {
        if s["shadowRootType"].as_str() != Some("user-agent") {
            c += count_elements(s);
        }
    }
    if let Some(d) = n.get("contentDocument") {
        c += count_elements(d);
    }
    c
}

/// Content documents of the first-level iframes (the player's replay frame).
fn iframe_documents(n: &Value, out: &mut Vec<Value>) {
    if let Some(d) = n.get("contentDocument") {
        out.push(d.clone());
        return;
    }
    for c in n["children"].as_array().into_iter().flatten() {
        iframe_documents(c, out);
    }
}

/// Engine-level measures. `replay`: only the player's iframe document(s) count.
async fn measure(c: &CdpClient, replay: bool) -> Metrics {
    let gd = c
        .call_with_timeout(None, "DOM.getDocument", json!({ "depth": -1, "pierce": true }), Duration::from_secs(30))
        .await
        .unwrap();
    let elements = if replay {
        let mut docs = Vec::new();
        iframe_documents(&gd["root"], &mut docs);
        docs.iter().map(count_elements).sum()
    } else {
        count_elements(&gd["root"])
    };
    let snap = c
        .call_with_timeout(None, "DOMSnapshot.captureSnapshot", json!({ "computedStyles": [] }), Duration::from_secs(30))
        .await
        .unwrap();
    let strings: Vec<&str> = snap["strings"].as_array().unwrap().iter().map(|s| s.as_str().unwrap_or("")).collect();
    let mut words = HashMap::new();
    for (i, doc) in snap["documents"].as_array().unwrap().iter().enumerate() {
        if replay && i == 0 {
            continue;
        }
        for t in doc["layout"]["text"].as_array().into_iter().flatten() {
            if let Some(s) = t.as_i64().filter(|s| *s >= 0).and_then(|s| strings.get(s as usize)) {
                for w in s.split_whitespace() {
                    *words.entry(w.to_lowercase()).or_insert(0) += 1;
                }
            }
        }
    }
    Metrics { elements, words }
}

async fn screenshot(c: &CdpClient, path: &Path) {
    let shot = c
        .call_with_timeout(None, "Page.captureScreenshot", json!({ "format": "png" }), Duration::from_secs(30))
        .await
        .unwrap();
    use base64::Engine;
    let png = base64::engine::general_purpose::STANDARD.decode(shot["data"].as_str().unwrap()).unwrap();
    std::fs::write(path, png).unwrap();
}

fn side_by_side(paths: &[PathBuf], out: &Path) {
    let imgs: Vec<image::RgbaImage> = paths.iter().map(|p| image::open(p).unwrap().to_rgba8()).collect();
    let gap = 16;
    let w: u32 = imgs.iter().map(|i| i.width()).sum::<u32>() + gap * (imgs.len() as u32 - 1);
    let h = imgs.iter().map(|i| i.height()).max().unwrap();
    let mut canvas = image::RgbaImage::from_pixel(w, h, image::Rgba([255, 0, 255, 255]));
    let mut x = 0;
    for img in &imgs {
        image::imageops::overlay(&mut canvas, img, x as i64, 0);
        x += img.width() + gap;
    }
    canvas.save(out).unwrap();
}

struct SiteResult {
    name: String,
    live_elements: usize,
    replay_elements: usize,
    element_ratio: f64,
    word_ratio: f64,
    t0_word_ratio: f64,
    self_check: String,
    reads: String,
    side_png: PathBuf,
}

async fn run_site(site: &Site, out: &Path) -> SiteResult {
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(site.url.clone()),
        viewport_w: W,
        viewport_h: H,
        color_scheme: site.scheme,
        canvas_fps: 2,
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

    tokio::time::sleep(Duration::from_millis(2000)).await;
    user.call(
        "Input.dispatchMouseEvent",
        json!({ "type": "mouseWheel", "x": W / 2, "y": H / 2, "deltaX": 0, "deltaY": 500 }),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(3000)).await;

    let live = measure(&user, false).await;
    let live_png = out.join(format!("{}.live.png", site.name));
    screenshot(&user, &live_png).await;
    let (archive, report) = recorder.stop_with_report().await.expect("stop");
    let bytes = archive.encode().unwrap();
    std::fs::write(out.join(format!("{}.dcast", site.name)), &bytes).unwrap();
    let end_ms = archive.doc.meta.duration_ms;

    // Replay at the recorded viewport, 1:1, in a separate browser.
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
    let mut routes = HashMap::new();
    routes.insert("/".to_string(), ("text/html; charset=utf-8".to_string(), html.into_bytes()));
    routes.insert("/player.min.js".to_string(), ("application/javascript".to_string(), PLAYER_MIN_JS.as_bytes().to_vec()));
    routes.insert("/r.dcast".to_string(), ("application/octet-stream".to_string(), bytes));
    let server = EphemeralServer::start(routes).await.unwrap();
    let chrome = launch_chrome(&ChromeLaunchOpts { viewport_w: W, viewport_h: H, ..Default::default() }).await.unwrap();
    let page = chrome.page_targets().await.unwrap().into_iter().find(|t| t.target_type == "page").unwrap();
    let rc = CdpClient::connect(page.web_socket_debugger_url.as_deref().unwrap()).await.unwrap();
    rc.call(
        "Emulation.setDeviceMetricsOverride",
        json!({ "width": W, "height": H, "deviceScaleFactor": 1, "mobile": false }),
    )
    .await
    .unwrap();
    rc.call("Page.navigate", json!({ "url": format!("{}/", server.base_url) })).await.unwrap();
    let seek = |ms: u64| {
        format!(
            "(async () => {{ for (let i = 0; i < 200 && !window.__p; i++) await new Promise(r => setTimeout(r, 50)); \
             await window.__p.seek({ms}); const f = document.querySelector('iframe'); \
             if (f && f.contentDocument && f.contentDocument.fonts) await f.contentDocument.fonts.ready; \
             await new Promise(r => setTimeout(r, 400)); return true; }})()"
        )
    };
    rc.eval_json(None, &seek(0), true, Duration::from_secs(30)).await.unwrap();
    let t0 = measure(&rc, true).await;
    let t0_png = out.join(format!("{}.t0.png", site.name));
    screenshot(&rc, &t0_png).await;
    rc.eval_json(None, &seek(end_ms), true, Duration::from_secs(30)).await.unwrap();
    let end = measure(&rc, true).await;
    let end_png = out.join(format!("{}.end.png", site.name));
    screenshot(&rc, &end_png).await;
    chrome.shutdown().await;
    server.shutdown();

    let side_png = out.join(format!("{}.side.png", site.name));
    side_by_side(&[live_png, t0_png, end_png], &side_png);
    let check = report.self_check.as_ref();
    let r = &report.reads;
    SiteResult {
        name: site.name.clone(),
        live_elements: live.elements,
        replay_elements: end.elements,
        element_ratio: end.elements.min(live.elements) as f64 / end.elements.max(live.elements).max(1) as f64,
        word_ratio: end.word_overlap(&live),
        t0_word_ratio: t0.word_overlap(&live),
        self_check: check
            .map(|c| format!("{} ({}/{})", if c.ok { "ok" } else { "DRIFT" }, c.replayed_nodes, c.expected_nodes))
            .unwrap_or_else(|| "-".into()),
        reads: format!(
            "{} reads, avg {:.0} ms, max {} ms, {} retried",
            r.reads,
            r.total_ms as f64 / r.reads.max(1) as f64,
            r.max_ms,
            r.retries
        ),
        side_png,
    }
}

#[tokio::test]
async fn live_site_fidelity() {
    if std::env::var("DOMCAST_LIVE_SITES").as_deref() != Ok("1") {
        eprintln!("skipping real-site fidelity harness (set DOMCAST_LIVE_SITES=1)");
        return;
    }
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fidelity");
    std::fs::create_dir_all(&out).unwrap();
    let mut rows = vec![
        "| site | live elements | replay elements | element ratio | word ratio (end) | word ratio (t=0) | self-check | state reads | side-by-side |".to_string(),
        "|---|---|---|---|---|---|---|---|---|".to_string(),
    ];
    let mut failures = Vec::new();
    for site in sites() {
        let r = run_site(&site, &out).await;
        let row = format!(
            "| {} | {} | {} | {:.3} | {:.3} | {:.3} | {} | {} | {} |",
            r.name,
            r.live_elements,
            r.replay_elements,
            r.element_ratio,
            r.word_ratio,
            r.t0_word_ratio,
            r.self_check,
            r.reads,
            r.side_png.display()
        );
        eprintln!("{row}");
        rows.push(row);
        if r.element_ratio < MIN_RATIO || r.word_ratio < MIN_RATIO || r.t0_word_ratio < MIN_T0_RATIO || !r.self_check.starts_with("ok") {
            failures.push(r.name.clone());
        }
    }
    std::fs::write(out.join("summary.md"), rows.join("\n") + "\n").unwrap();
    assert!(failures.is_empty(), "fidelity below threshold for: {failures:?} (see target/fidelity/summary.md)");
}
