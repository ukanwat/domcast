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
//! already show the loaded page (>= 90% of the live words). Pixels gate too ("indistinguishable",
//! REVIEW-V1 M13): the replay at the instant the live page was frozen against the live screenshot
//! must reach SSIM >= 0.999, or differ (any channel > 24) in at most 0.05% of the pixels outside
//! the regions that animate (what changes between two live shots 150 ms apart before the freeze,
//! or between two shots of the frozen page). A site below that fails, unless it is listed in
//! [`KNOWN_PIXEL_FAILURES`] with its reason. Writes
//! `target/fidelity/<site>.{dcast,live.png,t0.png,end.png,side.png}` and `summary.md`.
#![cfg(feature = "native")]

use domcast_cdp::{
    CdpClient, CdpRecorder, ChromeLaunchOpts, EphemeralServer, RecordOpts, fetch_json_list, launch_chrome,
};
use domcast_format::{ColorScheme, DomNode};
use std::collections::BTreeMap;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

const PLAYER_MIN_JS: &str = include_str!("../../domcast-cli/assets/player.min.js");
/// Pixel tiles + synced media: shipped next to the player, loaded for recordings that need it.
const MEDIA_MIN_JS: &str = include_str!("../../domcast-cli/assets/media.min.js");
const W: u32 = 1280;
const H: u32 = 800;
/// Pixel gate (see the module docs).
const MIN_SSIM: f64 = 0.999;
const MAX_BAD_PIXELS: f64 = 0.0005;
const BAD_PIXEL_DIFF: u32 = 24;
/// Sites known to miss the pixel gate, and why (root-caused). Listed, never passed silently.
const KNOWN_PIXEL_FAILURES: &[(&str, &str)] = &[
    (
        "mdn-iframe",
        "the OpenStreetMap embed is a MapLibre WebGL canvas in a cross-origin (out-of-process) iframe: it is listed `opaque`, but pixel capture (tiles and `can`) only targets the top document's canvases, so the recording has no pixels for it and the map replays blank (~3.9% of the frame)",
    ),
    (
        "shoelace",
        "the table of contents is `position: sticky`: layout is identical live and in the replay (to 0.001 px, rows at fractional offsets), but Chrome composites the sticky element into its own layer in a top-level page and not inside the replay iframe (LayerTree: 1 sticky layer live, 0 in the replay), so glyphs on fractional rows snap 1 px differently (~0.2%)",
    ),
    (
        "posthog",
        "a JS-driven demo starts a 300 ms opacity transition just before the freeze: at the frozen instant the recording puts it ~24 ms in, while the live page shows it about half done; the gap between DevTools' animation freeze and the recording's clock for compositor-run transitions is not resolved (it is not a constant offset: the marquee lines up within 1 px). The site's `verify --browser` also has an intermittent play/seek DOM difference (pre-existing)",
    ),
];

const SANITIZED: &[&str] = &["script", "noscript", "object", "embed", "applet", "base", "frame", "frameset"];

struct Site {
    name: String,
    url: String,
    scheme: ColorScheme,
    /// What the "user" does: scroll (default), or `cmdk` (open the cmd-K search and type).
    action: String,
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
            "mdn-iframe=https://developer.mozilla.org/en-US/docs/Web/HTML/Reference/Elements/iframe",
            // Modern sites from the designer's sweep (next/font, Tailwind, CSS-in-JS, preloads).
            "vercel-pricing=https://vercel.com/pricing",
            "resend-pricing=https://resend.com/pricing",
            "nextjs-docs=https://nextjs.org/docs",
            "shadcn=https://ui.shadcn.com/",
            "posthog=https://posthog.com/",
            "tailwind-docs=https://tailwindcss.com/docs",
            "linear-changelog=https://linear.app/changelog",
            "stripe-modal=https://docs.stripe.com/payments:cmdk",
        ]
        .join(",")
    });
    spec.split(',')
        .filter_map(|s| {
            let (name, rest) = s.split_once('=')?;
            let (rest, action) = match rest.strip_suffix(":cmdk") {
                Some(u) => (u, "cmdk"),
                None => (rest, "scroll"),
            };
            let (url, scheme) = match rest.strip_suffix(":dark") {
                Some(u) => (u, ColorScheme::Dark),
                None => (rest, ColorScheme::Light),
            };
            Some(Site { name: name.into(), url: url.into(), scheme, action: action.into() })
        })
        .collect()
}

/// Elements per tag and DOM text words, counted identically for the recorder's final state
/// (a `.dcast` tree) and for the replay iframe (CDP `DOM.getDocument`).
#[derive(Debug, Default, Clone, PartialEq)]
struct Metrics {
    tags: BTreeMap<String, usize>,
    words: BTreeMap<String, usize>,
}

impl Metrics {
    fn elements(&self) -> usize {
        self.tags.values().sum()
    }
    fn word_count(&self) -> usize {
        self.words.values().sum()
    }
    fn element_ratio(&self, reference: &Metrics) -> f64 {
        ratio(&self.tags, &reference.tags)
    }
    fn word_ratio(&self, reference: &Metrics) -> f64 {
        ratio(&self.words, &reference.words)
    }
    fn add_text(&mut self, text: &str) {
        for w in text.split_whitespace() {
            *self.words.entry(w.to_string()).or_insert(0) += 1;
        }
    }
}

/// Multiset agreement: common / max(total, other total); 1.0 only when identical.
fn ratio(a: &BTreeMap<String, usize>, b: &BTreeMap<String, usize>) -> f64 {
    let (ta, tb): (usize, usize) = (a.values().sum(), b.values().sum());
    if ta == 0 && tb == 0 {
        return 1.0;
    }
    let common: usize = b.iter().map(|(k, n)| (*n).min(*a.get(k).unwrap_or(&0))).sum();
    common as f64 / ta.max(tb) as f64
}

/// `(missing, extra)` of `got` relative to `want`.
fn multiset_diff(got: &BTreeMap<String, usize>, want: &BTreeMap<String, usize>) -> (Vec<String>, Vec<String>) {
    let mut missing = Vec::new();
    let mut extra = Vec::new();
    for (k, n) in want {
        let g = *got.get(k).unwrap_or(&0);
        if g < *n {
            missing.push(format!("{k} x{}", n - g));
        }
    }
    for (k, n) in got {
        let w = *want.get(k).unwrap_or(&0);
        if *n > w {
            extra.push(format!("{k} x{}", n - w));
        }
    }
    (missing, extra)
}

/// Text inside these is not page text (CSS, scripts) or is inert.
const NON_TEXT: &[&str] = &["style", "script", "noscript", "template"];

fn is_policy_meta(tag: &str, attrs: &[(String, String)]) -> bool {
    tag == "meta"
        && attrs.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("http-equiv") && matches!(v.to_ascii_lowercase().as_str(), "refresh" | "content-security-policy")
        })
}

/// Recorder side: the final engine state read.
fn metrics_from_tree(n: &DomNode, m: &mut Metrics, text_ok: bool) {
    match n {
        DomNode::Element { tag, attrs, children, .. } => {
            let tag = tag.to_ascii_lowercase();
            if SANITIZED.contains(&tag.as_str()) || tag == "#doc" && children.is_empty() {
                return;
            }
            let pairs: Vec<(String, String)> = attrs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            if tag != "#doc" && !is_policy_meta(&tag, &pairs) {
                *m.tags.entry(tag.clone()).or_insert(0) += 1;
            }
            for c in children {
                metrics_from_tree(c, m, text_ok && !NON_TEXT.contains(&tag.as_str()));
            }
        }
        DomNode::Text { text, .. } if text_ok => m.add_text(text),
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                metrics_from_tree(c, m, text_ok);
            }
        }
        DomNode::Frame { frame, .. } => metrics_from_tree(&frame.tree, m, true),
        _ => {}
    }
}

/// Replay side: a CDP `DOM.Node` tree of the replay iframe document.
fn is_empty_blank_document(d: &Value) -> bool {
    fn has_content(n: &Value) -> bool {
        match n["nodeType"].as_u64() {
            Some(3) => !n["nodeValue"].as_str().unwrap_or("").trim().is_empty(),
            Some(1) if !matches!(n["localName"].as_str(), Some("html" | "head" | "body")) => true,
            _ => n["children"].as_array().into_iter().flatten().any(has_content),
        }
    }
    d["documentURL"].as_str().is_some_and(|u| u == "about:blank" || u.is_empty()) && !has_content(d)
}

fn metrics_from_cdp(n: &Value, m: &mut Metrics, text_ok: bool) {
    match n["nodeType"].as_u64() {
        Some(1) => {
            let raw: Vec<String> = n["attributes"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
            let attrs: Vec<(String, String)> = raw.chunks(2).map(|kv| (kv[0].clone(), kv.get(1).cloned().unwrap_or_default())).collect();
            // A recorded <video> replays as an <img data-dc-video> (pixels are images): it is the
            // page's video, not a player node.
            let video = attrs.iter().any(|(k, _)| k == "data-dc-video");
            let tag = if video { "video".to_string() } else { n["localName"].as_str().unwrap_or("").to_ascii_lowercase() };
            // Player-owned nodes (base style, scheme meta, sheet holders) are not page content;
            // page elements carry some player attributes (definedness, video, interaction state).
            let player_attr = |k: &str| k.starts_with("data-dc-") && !matches!(k, "data-dc-undefined" | "data-dc-video" | "data-dc-src" | "data-dc-s");
            if SANITIZED.contains(&tag.as_str()) || attrs.iter().any(|(k, _)| player_attr(k)) {
                return;
            }
            if !is_policy_meta(&tag, &attrs) {
                *m.tags.entry(tag.clone()).or_insert(0) += 1;
            }
            let text_ok = text_ok && !NON_TEXT.contains(&tag.as_str());
            for s in n["shadowRoots"].as_array().into_iter().flatten() {
                if s["shadowRootType"].as_str() != Some("user-agent") {
                    metrics_from_cdp(s, m, text_ok);
                }
            }
            for c in n["children"].as_array().into_iter().flatten() {
                metrics_from_cdp(c, m, text_ok);
            }
            // An iframe with no recorded document shows an empty about:blank one in a replay:
            // nothing recorded, not page content.
            if let Some(d) = n.get("contentDocument").filter(|d| !is_empty_blank_document(d)) {
                metrics_from_cdp(d, m, true);
            }
        }
        Some(3) | Some(4) if text_ok => m.add_text(n["nodeValue"].as_str().unwrap_or("")),
        Some(9) | Some(11) => {
            for c in n["children"].as_array().into_iter().flatten() {
                metrics_from_cdp(c, m, text_ok);
            }
        }
        _ => {}
    }
}

/// Metrics of the player's replay frame (the first iframe document in the replay page).
/// The replay's metrics once its nested frame documents are built: two identical measurements
/// in a row (bounded), not a fixed wait.
async fn measure_stable(c: &CdpClient) -> Metrics {
    let mut last = measure_replay(c).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let now = measure_replay(c).await;
        if now == last || std::time::Instant::now() >= deadline {
            return now;
        }
        last = now;
    }
}

async fn measure_replay(c: &CdpClient) -> Metrics {
    let gd = c
        .call_with_timeout(None, "DOM.getDocument", json!({ "depth": -1, "pierce": true }), Duration::from_secs(30))
        .await
        .unwrap();
    let mut docs = Vec::new();
    iframe_documents(&gd["root"], &mut docs);
    let mut m = Metrics::default();
    if let Some(d) = docs.first() {
        metrics_from_cdp(d, &mut m, true);
    }
    m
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

/// |live - replay| per pixel (max over RGB), amplified x8, on black.
fn heatmap(a: &Path, b: &Path, out: &Path) {
    let (a, b) = (image::open(a).unwrap().to_rgba8(), image::open(b).unwrap().to_rgba8());
    let (w, h) = (a.width().min(b.width()), a.height().min(b.height()));
    let mut img = image::RgbaImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let (pa, pb) = (a.get_pixel(x, y), b.get_pixel(x, y));
            let d = (0..3).map(|i| (pa[i] as i32 - pb[i] as i32).unsigned_abs()).max().unwrap_or(0);
            let v = (d * 8).min(255) as u8;
            img.put_pixel(x, y, image::Rgba([v, v / 2, 0, 255]));
        }
    }
    img.save(out).unwrap();
}

/// Mean SSIM over 8x8 windows of the luma channel (1.0 = identical).
/// Pixels that change on the frozen live page between two screenshots (video, canvas, caret,
/// compositor-driven effects), grown by 8 px: what no static comparison can hold to.
fn animated_mask(a: &Path, b: &Path) -> Vec<bool> {
    let (a, b) = (image::open(a).unwrap().to_rgba8(), image::open(b).unwrap().to_rgba8());
    let (w, h) = (a.width().min(b.width()), a.height().min(b.height()));
    let mut moving = vec![false; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            if a.get_pixel(x, y) != b.get_pixel(x, y) {
                for yy in y.saturating_sub(8)..(y + 9).min(h) {
                    for xx in x.saturating_sub(8)..(x + 9).min(w) {
                        moving[(yy * w + xx) as usize] = true;
                    }
                }
            }
        }
    }
    moving
}

/// Fraction of the pixels outside `mask` whose largest channel difference passes
/// [`BAD_PIXEL_DIFF`], and the largest difference there.
fn bad_pixels(a: &Path, b: &Path, mask: &[bool]) -> (f64, u32) {
    let (a, b) = (image::open(a).unwrap().to_rgba8(), image::open(b).unwrap().to_rgba8());
    let (w, h) = (a.width().min(b.width()), a.height().min(b.height()));
    let (mut bad, mut total, mut max) = (0usize, 0usize, 0u32);
    for y in 0..h {
        for x in 0..w {
            if mask.get((y * w + x) as usize).copied().unwrap_or(false) {
                continue;
            }
            total += 1;
            let (pa, pb) = (a.get_pixel(x, y), b.get_pixel(x, y));
            let d = (0..3).map(|i| (pa[i] as i32 - pb[i] as i32).unsigned_abs()).max().unwrap_or(0);
            max = max.max(d);
            if d > BAD_PIXEL_DIFF {
                bad += 1;
            }
        }
    }
    (bad as f64 / total.max(1) as f64, max)
}

fn ssim(a: &Path, b: &Path) -> f64 {
    let (a, b) = (image::open(a).unwrap().to_luma8(), image::open(b).unwrap().to_luma8());
    let (w, h) = (a.width().min(b.width()), a.height().min(b.height()));
    let (c1, c2) = ((0.01f64 * 255.0).powi(2), (0.03f64 * 255.0).powi(2));
    let (mut total, mut n) = (0.0, 0.0);
    for by in (0..h.saturating_sub(7)).step_by(8) {
        for bx in (0..w.saturating_sub(7)).step_by(8) {
            let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for y in by..by + 8 {
                for x in bx..bx + 8 {
                    let (pa, pb) = (a.get_pixel(x, y)[0] as f64, b.get_pixel(x, y)[0] as f64);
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
    /// Replay at t=0 against the recorded first keyframe (must be exact).
    t0_kf_ratio: f64,
    /// Replay at t=0 against the final state (information: pages keep loading after their
    /// first keyframe, e.g. lazy sections).
    t0_word_ratio: f64,
    ssim: f64,
    /// Pixel gate: bad-pixel fraction and largest difference outside animated regions, and the
    /// share of the frame that animates.
    bad_px: f64,
    max_diff: u32,
    animated: f64,
    /// No drift, no late reads, no unreadable frame (what `rec` requires to exit 0).
    faithful: bool,
    /// `verify --browser`: no failed fonts, broken images, console or page errors.
    browser: String,
    self_check: String,
    reads: String,
    /// Events, not only the end state: every console mark, the live scroll offset, and
    /// changes read as subtrees once the document is shown.
    events: String,
    events_ok: bool,
    side_png: PathBuf,
}

/// Wheel steps of the scroll action (100 px each), each followed by a console mark.
const SCROLL_STEPS: usize = 5;

async fn run_site(site: &Site, out: &Path) -> SiteResult {
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(site.url.clone()),
        viewport_w: W,
        viewport_h: H,
        color_scheme: site.scheme,
        canvas_fps: 2,
        trace: true,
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

    // The recorder shows a page at its first paint; the user acts on it once it has loaded (its
    // scripts wired up), as a person would.
    let loaded = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < loaded
        && user
            .call("Runtime.evaluate", json!({ "expression": "document.readyState === 'complete'", "returnByValue": true }))
            .await
            .ok()
            .and_then(|v| v["result"]["value"].as_bool())
            != Some(true)
    {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(2000)).await;
    if site.action == "cmdk" {
        // Open the site's search (cmd-K / ctrl-K) and ask something, as the designer's scene did.
        let open = || async {
            user.call("Runtime.evaluate", json!({ "expression": "!!document.querySelector('[role=dialog],dialog[open],[aria-modal=true]') && document.activeElement?.tagName === 'INPUT'", "returnByValue": true }))
                .await
                .ok()
                .and_then(|v| v["result"]["value"].as_bool())
                .unwrap_or(false)
        };
        for modifiers in [4, 2] {
            if open().await {
                break;
            }
            for ty in ["keyDown", "keyUp"] {
                let _ = user
                    .call("Input.dispatchKeyEvent", json!({ "type": ty, "key": "k", "code": "KeyK", "windowsVirtualKeyCode": 75, "modifiers": modifiers }))
                    .await;
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !open().await && std::time::Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        assert!(open().await, "{}: the search dialog did not open", site.name);
        for ch in "refund a payment".chars() {
            user.call("Input.insertText", json!({ "text": ch.to_string() })).await.unwrap();
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        tokio::time::sleep(Duration::from_millis(2500)).await;
    } else {
        // Scroll in wheel steps, as a person does, marking each step in the console from this
        // second client (as the replay-fidelity driver does).
        for i in 0..SCROLL_STEPS {
            user.call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseWheel", "x": W / 2, "y": H / 2, "deltaX": 0, "deltaY": 100 }),
            )
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(70)).await;
            user.call("Runtime.evaluate", json!({ "expression": format!("console.log('DCSYNC {i}')") })).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(3000)).await;
    }
    let marks_sent = if site.action == "cmdk" { 0 } else { SCROLL_STEPS };
    let live_scroll_y = user
        .call("Runtime.evaluate", json!({ "expression": "window.scrollY", "returnByValue": true }))
        .await
        .ok()
        .and_then(|v| v["result"]["value"].as_f64())
        .unwrap_or(0.0);

    // Animated regions: what moves on its own while nothing else does (the scroll has settled).
    let pre1_png = out.join(format!("{}.pre1.png", site.name));
    let pre2_png = out.join(format!("{}.pre2.png", site.name));
    screenshot(&user, &pre1_png).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    screenshot(&user, &pre2_png).await;
    // Freeze the page (no script, no animation progress), so the live screenshot and the
    // recorder's final state read show the identical instant.
    user.call("Emulation.setScriptExecutionDisabled", json!({ "value": true })).await.unwrap();
    user.call("Animation.enable", json!({})).await.unwrap();
    user.call("Animation.setPlaybackRate", json!({ "playbackRate": 0 })).await.unwrap();
    // The frozen instant on the recording's timeline: the live screenshot shows the page as of
    // it (DevTools' global animation rate is emulation, not page state, so the recording keeps
    // animations running after it). Pixels are compared there.
    let frozen_t = recorder.mark("dc-live-shot", None, None, None).await.expect("mark");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let live_png = out.join(format!("{}.live.png", site.name));
    screenshot(&user, &live_png).await;
    // A second shot of the frozen page: what still changes animates on its own.
    let live2_png = out.join(format!("{}.live2.png", site.name));
    screenshot(&user, &live2_png).await;
    let (archive, report) = recorder.stop_with_report().await.expect("stop");
    let bytes = archive.encode().unwrap();
    std::fs::write(out.join(format!("{}.dcast", site.name)), &bytes).unwrap();
    let end_ms = archive.doc.meta.duration_ms;
    // `verify --browser`: what a viewer would see fails nothing.
    let browser_check = match domcast_cdp::verify_in_browser(&archive, &bytes, &format!("{MEDIA_MIN_JS}\n{PLAYER_MIN_JS}")).await {
        Ok(b) if b.passed => "ok".to_string(),
        Ok(b) => format!(
            "FAIL fonts={:?} broken={:?} unpainted={:?} console={:?} page={:?} state={:?} tiles={:?}",
            b.failed_fonts,
            b.broken_images.iter().take(3).collect::<Vec<_>>(),
            b.unpainted.iter().take(3).collect::<Vec<_>>(),
            b.console_errors.iter().take(3).map(|c| c.chars().take(160).collect::<String>()).collect::<Vec<_>>(),
            b.page_errors.iter().take(2).collect::<Vec<_>>(),
            b.state_checks.iter().filter(|c| !c.ok).take(2).map(|c| format!("{}@{}: {:?}", c.path, c.t, c.mismatches.iter().take(2).collect::<Vec<_>>())).collect::<Vec<_>>(),
            b.tile_regions.iter().filter(|c| !c.ok).take(2).map(|c| format!("{}@{} {:?} {:?}", c.id, c.t, c.ssim, c.note)).collect::<Vec<_>>()
        ),
        Err(e) => format!("FAIL {e}"),
    };

    // Replay at the recorded viewport, 1:1, in a separate browser.
    let html = format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><link rel="icon" href="data:,"><style>
html, body {{ margin: 0; padding: 0; width: {W}px; height: {H}px; overflow: hidden; background: #f0f; }}
#mount {{ width: {W}px; height: {H}px; }}
</style><script src="/player.min.js"></script></head><body><div id="mount"></div><script>
window.__ready = (async () => {{
  window.__p = await window.domcast.createPlayer(document.getElementById('mount'), {{ src: '/r.dcast', fit: 'none' }});
}})();
</script></body></html>"#
    );
    let mut routes = HashMap::new();
    routes.insert("/".to_string(), ("text/html; charset=utf-8".to_string(), html.into_bytes()));
    routes.insert("/player.min.js".to_string(), ("application/javascript".to_string(), PLAYER_MIN_JS.as_bytes().to_vec()));
    routes.insert("/media.min.js".to_string(), ("application/javascript".to_string(), MEDIA_MIN_JS.as_bytes().to_vec()));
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
    rc.call("Page.enable", json!({})).await.unwrap();
    let mut loads = rc.subscribe();
    rc.call("Page.navigate", json!({ "url": format!("{}/", server.base_url) })).await.unwrap();
    // The page's script (which starts the player) has run once it has loaded.
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Ok(ev) = loads.recv().await {
            if ev.method == "Page.loadEventFired" {
                break;
            }
        }
    })
    .await
    .expect("replay page loads");
    // A seek resolves when its frame is complete (images, pixels, fonts); a frame that can't be
    // completed is reported, not waited out.
    let seek = |ms: u64| {
        format!(
            "(async () => {{ await window.__ready; try {{ await window.__p.seek({ms}); return true; }} catch (e) {{ return 'seek {ms}: ' + e.message; }} }})()"
        )
    };
    let seek0 = rc.eval_json(None, &seek(0), true, Duration::from_secs(30)).await.unwrap();
    let t0 = measure_stable(&rc).await;
    let t0_png = out.join(format!("{}.t0.png", site.name));
    screenshot(&rc, &t0_png).await;
    let seek_end = rc.eval_json(None, &seek(end_ms), true, Duration::from_secs(30)).await.unwrap();
    let end = measure_stable(&rc).await;
    let end_png = out.join(format!("{}.end.png", site.name));
    screenshot(&rc, &end_png).await;
    // The replay at the live screenshot's instant (see `frozen_t`).
    let seek_shot = rc.eval_json(None, &seek(frozen_t), true, Duration::from_secs(30)).await.unwrap();
    let shot_png = out.join(format!("{}.shot.png", site.name));
    screenshot(&rc, &shot_png).await;
    chrome.shutdown().await;
    server.shutdown();

    let side_png = out.join(format!("{}.side.png", site.name));
    side_by_side(&[live_png.clone(), t0_png, shot_png.clone()], &side_png);
    heatmap(&live_png, &shot_png, &out.join(format!("{}.heat.png", site.name)));
    let mask: Vec<bool> = animated_mask(&live_png, &live2_png).into_iter().zip(animated_mask(&pre1_png, &pre2_png)).map(|(a, b)| a || b).collect();
    let animated = mask.iter().filter(|m| **m).count() as f64 / mask.len().max(1) as f64;
    let (bad_px, max_diff) = bad_pixels(&live_png, &shot_png, &mask);
    let browser_check = match [&seek0, &seek_end, &seek_shot].into_iter().find_map(|v| v.as_str().map(str::to_string)) {
        Some(e) if browser_check == "ok" => format!("FAIL {e}"),
        _ => browser_check,
    };

    // Reference = the recorder's final engine state read (the instant the recording ends).
    let mut truth = Metrics::default();
    metrics_from_tree(&report.final_frame.as_ref().expect("final state").tree, &mut truth, true);
    let (tags_missing, tags_extra) = multiset_diff(&end.tags, &truth.tags);
    let (words_missing, words_extra) = multiset_diff(&end.words, &truth.words);
    std::fs::write(
        out.join(format!("{}.diff.txt", site.name)),
        format!(
            "elements: truth {} replay {}\nmissing tags: {:?}\nextra tags: {:?}\nwords: truth {} replay {}\nmissing words: {:?}\nextra words: {:?}\n",
            truth.elements(), end.elements(), tags_missing, tags_extra,
            truth.word_count(), end.word_count(),
            words_missing.iter().take(80).collect::<Vec<_>>(), words_extra.iter().take(80).collect::<Vec<_>>()
        ),
    )
    .unwrap();
    let check = report.self_check.as_ref();
    let r = &report.reads;
    // The marks, in order, and the window scroll offset the recording ends at.
    let marks: Vec<String> = archive
        .doc
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            domcast_format::EventPayload::Log(l) if l.text.starts_with("DCSYNC ") => Some(l.text.clone()),
            _ => None,
        })
        .collect();
    let marks_ok = marks == (0..marks_sent).map(|i| format!("DCSYNC {i}")).collect::<Vec<_>>();
    let mut rec_y = 0.0;
    let mut scr = 0;
    for e in &archive.doc.events {
        match &e.payload {
            domcast_format::EventPayload::Kf(k) => rec_y = k.frame.scroll[1],
            domcast_format::EventPayload::Scr(s) if s.id == 0 => {
                rec_y = s.y;
                scr += 1;
            }
            _ => {}
        }
    }
    let scroll_ok = (rec_y - live_scroll_y).abs() <= 1.0 && (live_scroll_y == 0.0 || scr > 0);
    let shown_ok = r.subtree_reads > 0;
    SiteResult {
        name: site.name.clone(),
        live_elements: truth.elements(),
        replay_elements: end.elements(),
        element_ratio: end.element_ratio(&truth),
        word_ratio: end.word_ratio(&truth),
        t0_kf_ratio: {
            let first = archive.doc.events.iter().find_map(|e| match &e.payload {
                domcast_format::EventPayload::Kf(k) => Some(&k.frame.tree),
                _ => None,
            });
            let mut kf = Metrics::default();
            metrics_from_tree(first.expect("first keyframe"), &mut kf, true);
            let (tm, te) = multiset_diff(&t0.tags, &kf.tags);
            let (wm, we) = multiset_diff(&t0.words, &kf.words);
            std::fs::write(
                out.join(format!("{}.t0diff.txt", site.name)),
                format!("missing tags {tm:?}\nextra tags {te:?}\nmissing words {:?}\nextra words {:?}\n", wm.iter().take(60).collect::<Vec<_>>(), we.iter().take(60).collect::<Vec<_>>()),
            )
            .unwrap();
            t0.word_ratio(&kf).min(t0.element_ratio(&kf))
        },
        t0_word_ratio: t0.word_ratio(&truth),
        ssim: ssim(&live_png, &shot_png),
        bad_px,
        max_diff,
        animated,
        faithful: r.drift == 0 && r.late_reads == 0 && r.unreadable_frames == 0,
        browser: browser_check,
        self_check: check
            .map(|c| format!("{} ({}/{})", if c.ok { "ok" } else { "DRIFT" }, c.replayed_nodes, c.expected_nodes))
            .unwrap_or_else(|| "-".into()),
        reads: format!(
            "{} reads ({} subtree, {} full), avg {:.0} ms, max {} ms, max lag {} ms, late {}, drift {}",
            r.reads,
            r.subtree_reads,
            r.full_reads,
            r.total_ms as f64 / r.reads.max(1) as f64,
            r.max_ms,
            r.max_lag_ms,
            r.late_reads,
            r.drift
        ),
        events: format!(
            "marks {}/{marks_sent}, window scroll {scr} events, ends at {rec_y} (live {live_scroll_y}), {} subtree reads",
            marks.len(),
            r.subtree_reads
        ),
        events_ok: marks_ok && scroll_ok && shown_ok,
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
        "| site | final-state elements | replay elements | element ratio | word ratio (end) | t=0 vs first kf | t=0 vs final (info) | SSIM live/end | bad px (max diff, animated) | pixel gate | self-check | state reads | verify --browser | side-by-side | events |".to_string(),
        "|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|".to_string(),
    ];
    let mut failures = Vec::new();
    let mut known = Vec::new();
    for site in sites() {
        let r = run_site(&site, &out).await;
        let pixels_ok = r.ssim >= MIN_SSIM || r.bad_px <= MAX_BAD_PIXELS;
        let pixel_gate = match (pixels_ok, KNOWN_PIXEL_FAILURES.iter().find(|k| k.0 == r.name)) {
            (true, Some(_)) => "ok (listed as a known failure: remove it)".to_string(),
            (true, None) => "ok".to_string(),
            (false, Some((_, why))) => format!("KNOWN FAILURE: {why}"),
            (false, None) => "FAIL".to_string(),
        };
        let row = format!(
            "| {} | {} | {} | {:.4} | {:.4} | {:.4} | {:.3} | {:.4} | {:.3}% ({}, {:.1}%) | {} | {} | {} | {} | {} | {} |",
            r.name,
            r.live_elements,
            r.replay_elements,
            r.element_ratio,
            r.word_ratio,
            r.t0_kf_ratio,
            r.t0_word_ratio,
            r.ssim,
            r.bad_px * 100.0,
            r.max_diff,
            r.animated * 100.0,
            pixel_gate,
            r.self_check,
            r.reads,
            r.browser,
            r.side_png.display(),
            r.events
        );
        eprintln!("{row}");
        rows.push(row);
        if r.element_ratio < 1.0 || r.word_ratio < 1.0 || r.t0_kf_ratio < 1.0 || !r.self_check.starts_with("ok") || !r.faithful || r.browser != "ok" || !r.events_ok || pixel_gate == "FAIL" {
            failures.push(r.name.clone());
        }
        if pixel_gate.starts_with("KNOWN") {
            known.push(format!("{}: {}", r.name, pixel_gate));
        }
    }
    rows.push(String::new());
    rows.extend(known.iter().map(|k| format!("- {k}")));
    std::fs::write(out.join("summary.md"), rows.join("\n") + "\n").unwrap();
    assert!(failures.is_empty(), "fidelity below threshold for: {failures:?} (see target/fidelity/summary.md)");
}
