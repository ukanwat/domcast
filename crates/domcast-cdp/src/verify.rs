use crate::chrome::{ChromeLaunchOpts, launch_chrome};
use crate::client::CdpClient;
use crate::server::EphemeralServer;
use base64::Engine as _;
use domcast_format::DcastArchive;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use thiserror::Error;
use tokio::sync::broadcast;

#[derive(Debug, Error)]
pub enum VerifyBrowserError {
    #[error(transparent)]
    Chrome(#[from] crate::chrome::ChromeError),
    #[error(transparent)]
    Cdp(#[from] crate::client::CdpError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("player failed to initialize: {0}")]
    PlayerInit(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserVerifyReport {
    pub broken_images: Vec<String>,
    pub failed_fonts: Vec<String>,
    pub console_errors: Vec<String>,
    pub page_errors: Vec<String>,
    pub seek_latency_ms: f64,
    /// Seeks that could not complete their frame (`seek()` rejected): the time and the nodes.
    #[serde(default)]
    pub unpainted: Vec<String>,
    /// Pixel tiles: the replayed element region vs the recorded pixels (the tile track decoded
    /// natively), at sampled instants. A region that does not show its pixels fails.
    #[serde(default)]
    pub tile_regions: Vec<TileRegionCheck>,
    /// Recorded state the replay must show at sampled instants, reached both by playback and by
    /// a fresh seek: scroll offsets, `content-visibility: auto` box sizes, the web fonts the browser loaded, and the same DOM on
    /// both paths. A mismatch means the replay shows something other than what was on screen.
    #[serde(default)]
    pub state_checks: Vec<StateCheck>,
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateCheck {
    pub t: u64,
    /// `"play"` (playback reached `t`) or `"seek"` (a fresh seek to `t`).
    pub path: String,
    /// What differs from the recording (or from the other path); empty when it matches.
    pub mismatches: Vec<String>,
    pub ok: bool,
}

/// What the recording says is on screen at `t` (from the reconstructed state).
fn state_samples(archive: &DcastArchive) -> Vec<serde_json::Value> {
    let doc = &archive.doc;
    let dur = doc.computed_duration_ms();
    let n = 8u64;
    (1..=n)
        .map(|i| dur * i / (n + 1))
        .chain([dur])
        .filter_map(|t| {
            let (t, dom) = domcast_format::state_at(doc, Some(t)).ok()?;
            let el: Vec<_> = dom
                .scroll_map
                .iter()
                .filter(|(id, _)| **id != 0 && dom.nodes.contains_key(id))
                .map(|(id, (x, y))| json!([id, x, y]))
                .collect();
            let sizes: Vec<_> = dom.sizes.iter().filter(|(id, _)| dom.nodes.contains_key(id)).map(|(id, (w, h))| json!([id, w, h])).collect();
            Some(json!({ "t": t, "scroll": dom.scroll, "el": el, "sizes": sizes, "webfonts": dom.webfonts }))
        })
        .collect()
}

/// Playback speed of the state check: at least 16x, and never more than ~8 s for the whole file.
fn state_rate(duration_ms: u64) -> f64 {
    (duration_ms as f64 / 8000.0).max(16.0)
}

/// A step that does not finish in this time counts as stuck: verify reports it and stops there.
/// (It is far above what any step takes: seeks run in tens of ms, playback in 8 s at most.)
const STEP_TIMEOUT: Duration = Duration::from_secs(30);

/// In the page: `play(s)` reaches a sample by playback (fast, through the incremental path),
/// `seek(s, i)` by a fresh seek from the end; each reports what differs from the recorded state,
/// and the seek what differs from playback's. (One call per step, so each one is bounded.)
const STATE_JS: &str = r#"(dur, rate) => {
  const p = window.__domcastPlayer;
  const byId = (id) => p.node(id);
  // The newest replay document: a new one is built in its own iframe (shown when its gate opens).
  const F = () => [...document.querySelectorAll('iframe')].pop();
  const dom = () => {
    const out = [];
    const walk = (n) => {
      if (n.nodeType === 1) {
        out.push('<' + n.localName + [...n.attributes].map((a) => ' ' + a.name + '=' + a.value).sort().join('')
          // Its animations at t, timed from the recording (playback and seek alike). A scroll-driven
          // one has no time (it follows the scroll offset, sampled only when a frame renders).
          + n.getAnimations().map((a) => ' @' + (a.animationName || a.transitionProperty || '')
            + (a.timeline === n.ownerDocument.timeline ? Math.round(a.currentTime) : 'scroll')).join(''));
        if (n.shadowRoot) walk(n.shadowRoot);
        if (n.localName === 'iframe' && n.contentDocument) walk(n.contentDocument);
      } else if (n.nodeType === 3) out.push(n.nodeValue);
      for (const c of n.childNodes) walk(c);
    };
    walk(F().contentDocument);
    // Pixel images get a blob URL per decode, so URLs compare as "blob:" (which frame shows is
    // the tile pixel check's job).
    return out.join('\n').replace(/blob:[^"')\s]*/g, 'blob:');
  };
  // Every document of the replay (frames included).
  const docs = (w) => [w.document, ...Array.from({ length: w.length }, (_, i) => docs(w[i])).flat()];
  const read = async (s) => {
    const w = F().contentWindow, bad = [];
    const near = (a, b) => Math.abs(a - b) <= 1;
    if (!near(w.scrollX, s.scroll[0]) || !near(w.scrollY, s.scroll[1]))
      bad.push(`window scroll ${w.scrollX},${w.scrollY} != recorded ${s.scroll[0]},${s.scroll[1]}`);
    for (const [id, x, y] of s.el) {
      const e = byId(id);
      // The document's own scroller is the window scroll, checked above (older recordings also
      // list it as an element, last updated whenever it last differed from the window).
      if (e && e === e.ownerDocument.scrollingElement) continue;
      if (e && (!near(e.scrollLeft, x) || !near(e.scrollTop, y))) bad.push(`node ${id} scroll ${e.scrollLeft},${e.scrollTop} != recorded ${x},${y}`);
    }
    for (const [id, bw, bh] of s.sizes) {
      const e = byId(id), b = e && e.getBoundingClientRect && e.getBoundingClientRect();
      if (b && (!near(b.width, bw) || !near(b.height, bh))) bad.push(`node ${id} box ${Math.round(b.width)}x${Math.round(b.height)} != recorded ${bw}x${bh} (content-visibility: auto)`);
    }
    // Every content-visibility: auto element needs its recorded box: without it the replay's
    // layout depends on what the viewer renders (older recordings: record again).
    const d = F().contentDocument, cv = [...d.querySelectorAll('*')].filter((e) => w.getComputedStyle(e).contentVisibility === 'auto').length;
    if (cv > s.sizes.length) bad.push(`${cv - s.sizes.length} content-visibility: auto element(s) without a recorded box (recorded before sizes were recorded? record again)`);
    // A web font the recorded browser drew with must load here too: without it the text falls
    // back to another font, which no failed load tells (its @font-face rule may be gone).
    const faces = docs(w).flatMap((x) => [...x.fonts]);
    for (const name of s.webfonts) {
      const of = faces.filter((f) => f.family.replace(/^(["'])(.*)\1$/, '$2') === name);
      await Promise.allSettled(of.map((f) => f.load()));
      if (!of.some((f) => f.status === 'loaded')) bad.push(`web font "${name}" was loaded when recorded, and the replay ${of.length ? 'cannot load it' : 'has no @font-face of it'}`);
    }
    return { bad, dom: dom() };
  };
  const settle = () => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  // Where two DOMs first differ, cut to what matters: the first differing line of each, around the
  // first differing character.
  const differ = (a, b) => {
    const x = a.split('\n'), y = b.split('\n');
    let i = 0; while (i < x.length && x[i] === y[i]) i++;
    const u = x[i] || '(nothing)', v = y[i] || '(nothing)';
    let k = 0; while (k < u.length && u[k] === v[k]) k++;
    const cut = (l) => (k > 40 ? l.slice(0, 20) + '…' + l.slice(k - 20, k + 60) : l.slice(0, 100));
    return `play has ${cut(u)} | seek has ${cut(v)}`;
  };
  const played = [];
  window.__dcState = {
    async play(s) {
      if (!played.length) await window.__dcSeek(0);
      p.setRate(rate);
      await window.__dcTry(s.t, p.playUntil(s.t)); await settle();
      p.setRate(1);
      const r = await read(s); played.push(r.dom);
      return r.bad;
    },
    async seek(s, i) {
      await window.__dcSeek(dur); await window.__dcSeek(s.t); await settle();
      const r = await read(s);
      if (r.dom !== played[i]) r.bad.push('playback and seek reach different DOM at this time: ' + differ(played[i], r.dom));
      return r.bad;
    },
  };
  return true;
}"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TileRegionCheck {
    pub id: u32,
    pub t: u64,
    /// SSIM / mean abs luma diff vs the recorded frame; `None` when it could not be measured.
    pub ssim: Option<f64>,
    pub mad: Option<f64>,
    pub ok: bool,
    pub note: Option<String>,
}

/// The recorded pixels of a tile decode run: `Some(None)` if the frames do not decode, `None` if
/// this build has no decoder.
#[cfg(feature = "tiles")]
#[allow(clippy::option_option)]
fn tile_reference(run: &[Vec<u8>]) -> Option<Option<(u32, u32, Vec<u8>)>> {
    let runs: Vec<&[u8]> = run.iter().map(|v| v.as_slice()).collect();
    Some(domcast_tiles::vp9::decode_rgb(&runs))
}

#[cfg(not(feature = "tiles"))]
#[allow(clippy::option_option)]
fn tile_reference(_run: &[Vec<u8>]) -> Option<Option<(u32, u32, Vec<u8>)>> {
    None
}

/// One instant of a tile track to check: the decode run (key frame .. sampled frame).
struct TileSample {
    id: u32,
    t: u64,
    run: Vec<Vec<u8>>,
}

/// Instants compared per track.
const TILE_CHECKS: usize = 2;

/// For each of up to 4 tracks (in the last epoch a track appears in), the instants to try, best
/// first: the last and the middle frame, then ones spread over the track, for a track whose
/// element is not on screen at those. Only VP9 tracks (the recorder's codec) are decodable here.
fn tile_samples(archive: &DcastArchive) -> (Vec<TileSample>, Vec<TileRegionCheck>) {
    use domcast_format::EventPayload;
    let mut tracks: std::collections::BTreeMap<(u32, u32), Vec<(u64, &domcast_format::TileEvent)>> = Default::default();
    let mut media = std::collections::BTreeSet::new();
    for e in &archive.doc.events {
        match &e.payload {
            EventPayload::Tile(t) => tracks.entry((t.epoch, t.id)).or_default().push((e.t, t)),
            EventPayload::Media(m) => {
                media.insert((m.epoch, m.id));
            }
            _ => {}
        }
    }
    // An element whose media bytes are packed shows them, not its tiles (the file is truer).
    tracks.retain(|k, _| !media.contains(k));
    let (mut samples, mut skipped) = (Vec::new(), Vec::new());
    for ((_, id), frames) in tracks.into_iter().rev().take(4) {
        if frames.iter().any(|(_, t)| t.drm) {
            continue; // a placeholder by design
        }
        let n = frames.len();
        let mut idxs = vec![n - 1];
        for i in std::iter::once(n / 2).chain((0..8).map(|k| n * k / 8)) {
            if n > 2 && !idxs.contains(&i) {
                idxs.push(i);
            }
        }
        if let Some(k) = (0..n).rev().find(|&k| frames[k].1.key) {
            let codec = frames[k].1.codec.clone().unwrap_or_default();
            if !codec.starts_with("vp09.") {
                skipped.push(TileRegionCheck { id, t: frames[n - 1].0, ssim: None, mad: None, ok: true, note: Some(format!("codec {codec} not checked")) });
                continue;
            }
        }
        for i in idxs {
            let k = (0..=i).rev().find(|&k| frames[k].1.key).unwrap_or(0);
            let run = frames[k..=i]
                .iter()
                .filter_map(|(_, t)| t.a.as_ref().and_then(|a| archive.assets.get(a)).cloned())
                .collect();
            samples.push(TileSample { id, t: frames[i].0, run });
        }
    }
    (samples, skipped)
}

const OUT_OF_VIEW: &str = "never in view at the sampled times: its pixels could not be compared";

/// Compares the part of an element that shows in the screenshot `img` with the same part of its
/// recorded frame; `r` is [`TILE_RECT_JS`]'s answer.
#[cfg(feature = "tiles")]
fn compare_visible(check: &mut TileRegionCheck, r: &serde_json::Value, img: &image::RgbImage, (rw, rh, rgb): (u32, u32, Vec<u8>)) {
    use image::imageops::{FilterType, crop_imm, resize};
    let num = |k: &str| r.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let (left, top) = (num("x").round() as i64, num("y").round() as i64);
    let (w, h) = (num("w").round().max(0.0) as i64, num("h").round().max(0.0) as i64);
    if w < 8 || h < 8 {
        check.note = Some("region too small to compare".into());
        check.ok = true;
        return;
    }
    let span = |from: f64, len: f64, start: i64, size: i64, limit: u32| {
        let a = (from - 0.01).ceil() as i64;
        let b = (from + len + 0.01).floor() as i64;
        (a.max(start).max(0), b.min(start + size).min(i64::from(limit)))
    };
    let (x0, x1) = span(num("vx"), num("vw"), left, w, img.width());
    let (y0, y1) = span(num("vy"), num("vh"), top, h, img.height());
    if x1 - x0 < 8 || y1 - y0 < 8 {
        check.note = Some(OUT_OF_VIEW.into());
        return;
    }
    let (cw, ch) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let Some(whole) = image::RgbImage::from_raw(rw, rh, rgb) else { return };
    let whole = resize(&whole, w as u32, h as u32, FilterType::Triangle);
    let reference = crop_imm(&whole, (x0 - left) as u32, (y0 - top) as u32, cw, ch).to_image();
    let actual = crop_imm(img, x0 as u32, y0 as u32, cw, ch).to_image();
    if let Some(m) = domcast_tiles::compare_region(reference.as_raw(), cw, ch, actual.as_raw(), cw, ch) {
        check.ssim = Some((m.ssim * 10_000.0).round() / 10_000.0);
        check.mad = Some((m.mad * 100.0).round() / 100.0);
        check.ok = m.ok();
    }
}

#[cfg(not(feature = "tiles"))]
fn compare_visible(_: &mut TileRegionCheck, _: &serde_json::Value, _: &image::RgbImage, _: (u32, u32, Vec<u8>)) {}

const TILE_RESTORE_JS: &str = "window.__dcTileCheck && window.__dcTileCheck(), true";

/// In the page: seeks, then returns where node `id`'s pixels are on screen (page px): its content
/// box, and the part of it that shows (`vx`..`vh`). A tile keeps the pixels of the parts scrolled
/// out of view, so an element not wholly in view is scrolled there first (undone by
/// TILE_RESTORE_JS). `null`: the replay has no such element; `{hidden: true}`: it has it but does
/// not paint it at `t` (the same question the recorder asks the page: `checkVisibility`).
const TILE_RECT_JS: &str = r#"async (id, t) => {
  const p = window.__domcastPlayer;
  // Resolves once the frame is painted (or the failure is recorded).
  await window.__dcSeek(t);
  const el = p.node(id), r = p.rect(id);
  if (!el || !el.isConnected || !r) return null;
  if (!el.checkVisibility({ visibilityProperty: true, opacityProperty: true, contentVisibilityAuto: true })
    || !(r.w > 0 && r.h > 0)) return { hidden: true };
  // The newest replay document (see STATE_JS).
  const frame = [...document.querySelectorAll('iframe')].pop(), doc = frame.contentDocument;
  // Only the element's own pixels: everything else is hidden (layout kept) for the screenshot,
  // so content lying over it in the page does not count. Undone by TILE_RESTORE_JS.
  // The recorded pixels are the composited result, ancestor effects included (e.g. a stats
  // panel inside an `opacity: 0.9` box); isolated over a hidden page those effects would apply
  // to nothing behind the element, so they are neutralised too.
  const hide = doc.createElement('style');
  hide.textContent = '*{visibility:hidden!important}';
  doc.head.appendChild(hide);
  const saved = [];
  const set = (e, k, v) => { saved.push([e, k, e.style.getPropertyValue(k), e.style.getPropertyPriority(k)]); e.style.setProperty(k, v, 'important'); };
  // Its pixels are its own background (media.min.js), so the element is the region.
  set(el, 'visibility', 'visible');
  for (let a = el; a && a.style; a = a.parentElement || (a.getRootNode && a.getRootNode().host)) {
    set(a, 'opacity', '1'); set(a, 'filter', 'none'); set(a, 'mix-blend-mode', 'normal');
  }
  const scrolls = [];
  for (let a = el.parentNode; a; a = a.parentNode || a.host) if (a.scrollTo && a.nodeType === 1) scrolls.push([a, a.scrollLeft, a.scrollTop]);
  window.__dcTileCheck = () => {
    for (const [e, left, top] of scrolls) if (e.scrollLeft !== left || e.scrollTop !== top) e.scrollTo({ left, top, behavior: 'instant' });
    hide.remove();
    for (const [e, k, v, p] of saved.reverse()) v ? e.style.setProperty(k, v, p) : e.style.removeProperty(k);
  };
  const settle = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
  // The part of the element no ancestor and no viewport clips, as the browser computes it.
  const seen = () => new Promise(r => { const o = new IntersectionObserver((es) => { o.disconnect(); r(es[es.length - 1].intersectionRect); }); o.observe(el); });
  await settle();
  let v = await seen();
  const all = el.getBoundingClientRect();
  if (v.width < all.width - 0.5 || v.height < all.height - 0.5) {
    el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
    await settle();
    v = await seen();
  }
  const box = el.getBoundingClientRect();
  const cs = doc.defaultView.getComputedStyle(el);
  const px = (k) => parseFloat(cs[k]) || 0;
  const x = box.left + px('borderLeftWidth') + px('paddingLeft'), y = box.top + px('borderTopWidth') + px('paddingTop');
  const w = box.width - px('borderLeftWidth') - px('borderRightWidth') - px('paddingLeft') - px('paddingRight');
  const h = box.height - px('borderTopWidth') - px('borderBottomWidth') - px('paddingTop') - px('paddingBottom');
  // The replay iframe's own page rect already includes the fit transform's offset.
  const s = r.screen.w / r.w, f = frame.getBoundingClientRect();
  return { x: f.left + x * s, y: f.top + y * s, w: w * s, h: h * s,
           vx: f.left + v.left * s, vy: f.top + v.top * s, vw: v.width * s, vh: v.height * s };
}"#;

/// Replays a `.dcast` archive in headless Chrome via `player.min.js` and verifies:
/// - 0 broken `<img>` (`naturalWidth === 0`)
/// - 0 failed web fonts (`document.fonts` faces whose recorded bytes do not load)
/// - 0 console/CSP/page errors
/// - backward `seek()` latency (ms)
/// - pixel tiles: each sampled tile region of the replay matches the recorded pixels
pub async fn verify_in_browser(
    archive: &DcastArchive,
    dcast_bytes: &[u8],
    player_js: &str,
) -> Result<BrowserVerifyReport, VerifyBrowserError> {
    let w = archive.doc.meta.viewport.w.max(320);
    let h = archive.doc.meta.viewport.h.max(240);
    let duration_ms = archive.doc.computed_duration_ms();

    let html = format!(
        r#"<!doctype html>
<html>
<head><meta charset="utf-8"><link rel="icon" href="data:,"><style>
html, body {{ margin: 0; padding: 0; width: {w}px; height: {h}px; overflow: hidden; }}
#mount {{ width: {w}px; height: {h}px; }}
</style><script src="/player.min.js"></script></head>
<body><div id="mount"></div><script>
// A seek resolves once its frame is complete; one that can't complete it is recorded, not thrown.
window.__dcUnpainted = [];
window.__dcTry = (t, done) => done.catch((e) => {{ window.__dcUnpainted.push(t + ' ms: ' + e.message); }});
window.__dcSeek = (t) => window.__dcTry(t, window.__domcastPlayer.seek(t));
window.__domcastReady = (async () => {{
  window.__domcastPlayer = await window.domcast.createPlayer(document.getElementById('mount'), {{
    src: '/recording.dcast', fit: 'contain', syncAnimations: true
  }});
  await window.__dcSeek(0);
  await document.fonts.ready;
  return true;
}})();
</script></body></html>"#
    );

    let mut routes: HashMap<String, (String, Vec<u8>)> = HashMap::new();
    routes.insert("/".into(), ("text/html; charset=utf-8".into(), html.into_bytes()));
    routes.insert(
        "/player.min.js".into(),
        ("application/javascript; charset=utf-8".into(), player_js.as_bytes().to_vec()),
    );
    routes.insert(
        "/recording.dcast".into(),
        ("application/octet-stream".into(), dcast_bytes.to_vec()),
    );
    let server = EphemeralServer::start(routes).await?;

    let chrome = launch_chrome(&ChromeLaunchOpts {
        headless: true,
        viewport_w: w,
        viewport_h: h,
        initial_url: Some("about:blank".into()),
        ..Default::default()
    })
    .await?;

    let targets = chrome.page_targets().await?;
    let ws_url = targets
        .iter()
        .find(|t| t.target_type == "page" && t.web_socket_debugger_url.is_some())
        .and_then(|t| t.web_socket_debugger_url.clone())
        .ok_or_else(|| VerifyBrowserError::PlayerInit("no page target".into()))?;

    let client = CdpClient::connect(&ws_url).await?;
    let mut rx = client.subscribe();
    let console_errors = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));
    let page_errors = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));

    let ce = console_errors.clone();
    let pe = page_errors.clone();
    let err_task = tokio::spawn(async move {
        loop {
            let ev = match rx.recv().await {
                Ok(e) => e,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            };
            match ev.method.as_str() {
                "Runtime.consoleAPICalled" => {
                    if ev.params.pointer("/args/0/value").and_then(|v| v.as_str()) == Some(END_SENTINEL) {
                        break;
                    }
                    if ev.params.get("type").and_then(|t| t.as_str()) == Some("error") {
                        let text = ev
                            .params
                            .get("args")
                            .and_then(|a| a.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|x| {
                                        x.get("value")
                                            .and_then(|v| v.as_str())
                                            .or_else(|| x.get("description").and_then(|d| d.as_str()))
                                    })
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            })
                            .unwrap_or_else(|| "console.error".into());
                        ce.lock().await.push(text);
                    }
                }
                "Runtime.exceptionThrown" => {
                    let desc = ev
                        .params
                        .pointer("/exceptionDetails/exception/description")
                        .or_else(|| ev.params.pointer("/exceptionDetails/text"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("uncaught exception")
                        .to_string();
                    pe.lock().await.push(desc);
                }
                "Log.entryAdded" => {
                    let level = ev.params.pointer("/entry/level").and_then(|v| v.as_str()).unwrap_or("");
                    if level == "error" {
                        let text = ev
                            .params
                            .pointer("/entry/text")
                            .and_then(|v| v.as_str())
                            .unwrap_or("browser log error")
                            .to_string();
                        let url = ev
                            .params
                            .pointer("/entry/url")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let full = if url.is_empty() {
                            text
                        } else {
                            format!("{text} ({url})")
                        };
                        if !is_markup_diagnostic(&full) {
                            ce.lock().await.push(full);
                        }
                    }
                }
                _ => {}
            }
        }
    });

    // The window size does not fix the page viewport in new headless mode: pin it, so the
    // replay is laid out (and screenshotted) at the recorded size.
    client
        .call("Emulation.setDeviceMetricsOverride", json!({ "width": w, "height": h, "deviceScaleFactor": 1, "mobile": false }))
        .await?;
    client.call("Page.enable", json!({})).await?;
    client.call("Runtime.enable", json!({})).await?;
    let _ = client.call("Log.enable", json!({})).await;
    if let Err(e) = player_ready(&client, &server.base_url).await {
        err_task.abort();
        client.close();
        chrome.shutdown().await;
        server.shutdown();
        return Err(e);
    }

    // Seek to end, then measure backward seek to 0.
    let audit_expr = format!(
        r#"(async () => {{
            await window.__dcSeek({duration_ms});
            await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
            const t0 = performance.now();
            await window.__dcSeek(0);
            const seekLatencyMs = Math.round((performance.now() - t0) * 100) / 100;

            const iframe = document.querySelector('iframe');
            const doc = iframe && iframe.contentDocument;
            const brokenImages = [];
            const failedFonts = [];
            if (doc) {{
                for (const img of doc.querySelectorAll('img')) {{
                    // Loading: it ends in load or error.
                    if (img.getAttribute('src') && !img.complete) {{
                        await new Promise(r => {{
                            img.addEventListener('load', r, {{ once: true }});
                            img.addEventListener('error', r, {{ once: true }});
                        }});
                    }}
                    if (img.getAttribute('src') && img.naturalWidth === 0) {{
                        brokenImages.push(img.getAttribute('src') || '<img>');
                    }}
                }}
                if (doc.fonts) {{
                    await doc.fonts.ready;
                    // A face fails when its recorded bytes do not load. Faces the page declares
                    // but the recording has no bytes for (unused faces, local() system fonts)
                    // fail as they would on a browser without them: not a replay error.
                    const key = (fam, w, st) => fam.replace(/["']/g, '') + '|' + w + '|' + st;
                    const packed = new Set();
                    const scan = (rules) => {{
                        for (const r of rules) {{
                            if (r.cssRules) scan(r.cssRules);
                            if (r.type === 5 && /blob:/.test(r.style.getPropertyValue('src'))) {{
                                packed.add(key(r.style.getPropertyValue('font-family'), r.style.getPropertyValue('font-weight') || 'normal', r.style.getPropertyValue('font-style') || 'normal'));
                            }}
                        }}
                    }};
                    for (const sh of [...doc.styleSheets, ...(doc.adoptedStyleSheets || [])]) {{
                        try {{ scan(sh.cssRules); }} catch (e) {{}}
                    }}
                    for (const f of doc.fonts) {{
                        if (f.status === 'error' && packed.has(key(f.family, f.weight, f.style))) {{
                            failedFonts.push(f.family);
                        }}
                    }}
                }}
            }}
            return {{ brokenImages, failedFonts, seekLatencyMs }};
        }})()"#
    );

    let audit = client
        .eval_json(None, &audit_expr, true, Duration::from_secs(15))
        .await?;

    // Pixel tiles: every sampled region must show the recorded pixels.
    let (samples, mut tile_regions) = tile_samples(archive);
    // Per track: instants compared, the last one the element was hidden at, and the last one it was
    // painted at but nothing brought it into view (e.g. a closed drawer).
    let mut seen: BTreeMap<u32, (usize, Option<u64>, Option<u64>)> = BTreeMap::new();
    for s in samples {
        let (compared, hidden, out_of_view) = seen.entry(s.id).or_default();
        if *compared >= TILE_CHECKS {
            continue;
        }
        let mut check = TileRegionCheck { id: s.id, t: s.t, ssim: None, mad: None, ok: false, note: None };
        let Some(reference) = tile_reference(&s.run) else {
            // A check that cannot run never passes silently.
            check.note = Some("this domcast build has no VP9 decoder (built without the `tiles` feature): tile pixels not checked".into());
            tile_regions.push(check);
            *compared = TILE_CHECKS;
            continue;
        };
        let rect = client.eval_json(None, &format!("({TILE_RECT_JS})({}, {})", s.id, s.t), true, STEP_TIMEOUT).await;
        // Not painted at this instant: no pixels to compare, so another one is taken.
        if rect.as_ref().is_ok_and(|r| r["hidden"] == true) {
            *hidden = Some(s.t);
            continue;
        }
        *compared += 1;
        match (reference, rect) {
            (None, _) => check.note = Some("recorded tile frames do not decode".into()),
            (_, Err(e)) => {
                check.note = Some(format!("not checked: {e}"));
                *compared = TILE_CHECKS; // (stuck, or broken the same way at every instant)
            }
            (_, Ok(r)) if r.is_null() => check.note = Some("the replay has no such element".into()),
            (Some((rw, rh, rgb)), Ok(r)) => {
                let shot = client.call("Page.captureScreenshot", json!({ "format": "png" })).await;
                let _ = client.eval_json(None, TILE_RESTORE_JS, false, Duration::from_secs(5)).await;
                let shot = shot?;
                let img = shot["data"]
                    .as_str()
                    .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
                    .and_then(|b| image::load_from_memory(&b).ok())
                    .map(|i| i.into_rgb8());
                if let Some(img) = img {
                    compare_visible(&mut check, &r, &img, (rw, rh, rgb));
                }
                if check.note.as_deref() == Some(OUT_OF_VIEW) {
                    *out_of_view = Some(s.t);
                    *compared -= 1;
                    continue;
                }
            }
        }
        tile_regions.push(check);
    }
    for (id, (compared, hidden, out_of_view)) in seen {
        let (t, ok, note) = match (compared, out_of_view, hidden) {
            // A check that could not run never passes silently.
            (0, Some(t), _) => (t, false, OUT_OF_VIEW),
            // Pixels nobody sees (older recorders kept the tiles of hidden elements): nothing to
            // show, nothing wrong. Said, not counted as compared.
            (0, None, Some(t)) => (t, true, "never on screen at the sampled times: nothing to compare"),
            _ => continue,
        };
        tile_regions.push(TileRegionCheck { id, t, ssim: None, mad: None, ok, note: Some(note.into()) });
    }

    // Recorded state: what was on screen, by playback and by seek.
    let samples = state_samples(archive);
    let mut state_checks: Vec<StateCheck> = Vec::new();
    if !samples.is_empty() {
        client.eval_json(None, &format!("({STATE_JS})({duration_ms}, {})", state_rate(duration_ms)), false, STEP_TIMEOUT).await?;
        let steps = samples.iter().map(|s| ("play", s)).chain(samples.iter().map(|s| ("seek", s)));
        for (n, (path, s)) in steps.enumerate() {
            let expr = format!("window.__dcState.{path}({s}, {})", n % samples.len());
            let res = client.eval_json(None, &expr, true, STEP_TIMEOUT).await;
            let stuck = res.is_err();
            let mismatches: Vec<String> = match res {
                Ok(v) => v.as_array().into_iter().flatten().filter_map(|m| m.as_str().map(str::to_string)).collect(),
                // Later steps start from this one's state: they would tell nothing.
                Err(e) => vec![format!("the replay did not get here ({e}); later times not checked")],
            };
            state_checks.push(StateCheck { t: s["t"].as_u64().unwrap_or(0), path: path.into(), ok: mismatches.is_empty(), mismatches });
            if stuck {
                break;
            }
        }
    }

    // Every console/page error the page logged so far is collected: the sentinel is logged after
    // them, and events arrive in order, so the collector has seen them all when it sees it.
    let _ = client.eval_json(None, &format!("console.debug({END_SENTINEL:?})"), false, Duration::from_secs(5)).await;
    let drained = tokio::time::timeout(Duration::from_secs(10), err_task).await;
    let unpainted: Vec<String> = client
        .eval_json(None, "window.__dcUnpainted", false, Duration::from_secs(5))
        .await
        .ok()
        .and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()))
        .unwrap_or_default();

    let broken_images: Vec<String> = audit
        .get("brokenImages")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let failed_fonts: Vec<String> = audit
        .get("failedFonts")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let seek_latency_ms = audit
        .get("seekLatencyMs")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);

    let mut ce = console_errors.lock().await.clone();
    let pe = page_errors.lock().await.clone();
    if drained.is_err() {
        ce.push("the page's console events did not arrive (no end sentinel)".into());
    }

    client.close();
    chrome.shutdown().await;
    server.shutdown();

    let passed = broken_images.is_empty()
        && unpainted.is_empty()
        && failed_fonts.is_empty()
        && ce.is_empty()
        && pe.is_empty()
        && tile_regions.iter().all(|c| c.ok)
        && state_checks.iter().all(|c| c.ok);

    Ok(BrowserVerifyReport {
        broken_images,
        failed_fonts,
        console_errors: ce,
        page_errors: pe,
        seek_latency_ms,
        unpainted,
        tile_regions,
        state_checks,
        passed,
    })
}

/// Logged (`console.debug`) after everything else a verify page logs: the error collector stops at it.
const END_SENTINEL: &str = "__domcast_verify_end__";

/// Loads the player page at `base` and waits for its player: the load event (the page's script,
/// which starts the player, has run), then the player's own ready promise. Either ends in the
/// player or an error naming why; the bounds only catch a browser that stopped answering.
async fn player_ready(client: &CdpClient, base: &str) -> Result<(), VerifyBrowserError> {
    let mut rx = client.subscribe();
    client.call("Page.navigate", json!({ "url": format!("{base}/") })).await?;
    let loaded = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match rx.recv().await {
                Ok(ev) if ev.method == "Page.loadEventFired" => return true,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return false,
            }
        }
    })
    .await;
    if loaded != Ok(true) {
        return Err(VerifyBrowserError::PlayerInit("the player page never loaded".into()));
    }
    client
        .eval_json(None, "window.__domcastReady", true, Duration::from_secs(20))
        .await
        .map_err(|e| VerifyBrowserError::PlayerInit(e.to_string()))?;
    Ok(())
}

/// Blink's attribute-parse diagnostics (`Error: <svg> attribute width: Expected length, "auto".`)
/// for markup the page really has: the replay reproduces the DOM faithfully, and these are
/// neither a URL nor a resource load. Every other console error counts.
fn is_markup_diagnostic(msg: &str) -> bool {
    let Some(rest) = msg.strip_prefix("Error: <") else { return false };
    let Some((tag, rest)) = rest.split_once("> attribute ") else { return false };
    let Some((attr, rest)) = rest.split_once(": ") else { return false };
    let ident = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == ':');
    ident(tag) && ident(attr) && rest.starts_with("Expected ")
}

/// Layout of one node of a replay at a given time: border box in recorded-viewport CSS px,
/// and (on request) a few computed styles.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NodeLayout {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "s")]
    pub styles: Option<BTreeMap<String, String>>,
}

/// Lays the recording out at `t_ms` in headless Chrome (the player, 1:1 at the recorded
/// viewport) and returns the boxes of `ids`. A `.dcast` stores no geometry: layout comes from
/// the same engine that recorded it.
pub async fn layout_at(
    archive: &DcastArchive,
    dcast_bytes: &[u8],
    player_js: &str,
    t_ms: u64,
    ids: &[u32],
    with_styles: bool,
) -> Result<BTreeMap<u32, NodeLayout>, VerifyBrowserError> {
    let w = archive.doc.meta.viewport.w.max(320);
    let h = archive.doc.meta.viewport.h.max(240);
    let html = format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><link rel="icon" href="data:,"><style>
html, body {{ margin: 0; padding: 0; width: {w}px; height: {h}px; overflow: hidden; }}
#mount {{ width: {w}px; height: {h}px; }}
</style><script src="/player.min.js"></script></head><body><div id="mount"></div><script>
window.__domcastReady = (async () => {{
  window.__domcastPlayer = await window.domcast.createPlayer(document.getElementById('mount'), {{ src: '/recording.dcast', fit: 'none' }});
  return true;
}})();
</script></body></html>"#
    );
    let mut routes: HashMap<String, (String, Vec<u8>)> = HashMap::new();
    routes.insert("/".into(), ("text/html; charset=utf-8".into(), html.into_bytes()));
    routes.insert("/player.min.js".into(), ("application/javascript; charset=utf-8".into(), player_js.as_bytes().to_vec()));
    routes.insert("/recording.dcast".into(), ("application/octet-stream".into(), dcast_bytes.to_vec()));
    let server = EphemeralServer::start(routes).await?;
    let chrome = launch_chrome(&ChromeLaunchOpts {
        headless: true,
        viewport_w: w,
        viewport_h: h,
        initial_url: Some("about:blank".into()),
        ..Default::default()
    })
    .await?;
    let result = async {
        let ws_url = chrome
            .page_targets()
            .await?
            .into_iter()
            .find(|t| t.target_type == "page" && t.web_socket_debugger_url.is_some())
            .and_then(|t| t.web_socket_debugger_url)
            .ok_or_else(|| VerifyBrowserError::PlayerInit("no page target".into()))?;
        let client = CdpClient::connect(&ws_url).await?;
        client.call("Page.enable", json!({})).await?;
        player_ready(&client, &server.base_url).await?;
        let ids_js = serde_json::to_string(ids).unwrap_or_else(|_| "[]".into());
        let expr = format!(
            r#"(async () => {{
  const p = window.__domcastPlayer; let ctx = null;
  const off = p.onFrame((ms, c) => {{ ctx = c; }});
  await p.seek({t_ms}); off();
  const out = {{}};
  for (const id of {ids_js}) {{
    const r = p.rect(id); if (!r) continue;
    const o = {{ x: r.x, y: r.y, w: r.w, h: r.h, visible: r.visible }};
    if ({with_styles} && ctx) {{
      let el = ctx.byId(id); if (el && el.nodeType === 3) el = el.parentElement;
      if (el && el.nodeType === 1) {{
        const cs = el.ownerDocument.defaultView.getComputedStyle(el);
        o.s = {{ display: cs.display, position: cs.position, color: cs.color, background: cs.backgroundColor,
                font: cs.fontSize + ' ' + cs.fontWeight + ' ' + cs.fontFamily.split(',')[0].trim(),
                opacity: cs.opacity, visibility: cs.visibility, z: cs.zIndex, overflow: cs.overflow }};
      }}
    }}
    out[id] = o;
  }}
  return out;
}})()"#
        );
        let v = client.eval_json(None, &expr, true, Duration::from_secs(30)).await?;
        client.close();
        let map: BTreeMap<String, NodeLayout> =
            serde_json::from_value(v).map_err(|e| VerifyBrowserError::PlayerInit(format!("layout result: {e}")))?;
        Ok(map.into_iter().filter_map(|(k, l)| Some((k.parse().ok()?, l))).collect())
    }
    .await;
    chrome.shutdown().await;
    server.shutdown();
    result
}

#[cfg(test)]
mod markup_tests {
    use super::is_markup_diagnostic;

    #[test]
    fn only_attribute_parse_diagnostics_are_markup() {
        assert!(is_markup_diagnostic(r#"Error: <svg> attribute width: Expected length, "auto". (http://127.0.0.1:1/player.min.js)"#));
        assert!(is_markup_diagnostic(r#"Error: <path> attribute d: Expected number, "M.87 19.x". (x)"#));
        assert!(!is_markup_diagnostic("Loading the image 'https://x/a.png' violates the following Content Security Policy directive"));
        assert!(!is_markup_diagnostic("Error: failed to load resource"));
    }
}
