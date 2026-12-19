//! Regression tests for findings from real-site recordings, against real Chrome (skipped
//! without it).
#![cfg(feature = "native")]

use domcast_cdp::{CdpClient, CdpRecorder, EphemeralServer, RecordOpts, fetch_json_list, find_chrome_binary};
use domcast_format::{EventPayload, PtrEvent, PtrKind, reconstruct_at};
use serde_json::json;
use std::collections::HashMap;
use std::time::Duration;

fn routes(list: &[(&str, &str, &str)]) -> HashMap<String, (String, Vec<u8>)> {
    list.iter()
        .map(|(p, ct, body)| (p.to_string(), (ct.to_string(), body.as_bytes().to_vec())))
        .collect()
}

/// A second CDP client on the recorded tab: the "user".
async fn user_of(recorder: &CdpRecorder) -> CdpClient {
    let port = recorder.debug_port().unwrap();
    let target = recorder.target_id().unwrap().to_string();
    let ws = fetch_json_list(&format!("http://127.0.0.1:{port}"))
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.id == target)
        .and_then(|t| t.web_socket_debugger_url)
        .unwrap();
    CdpClient::connect(&ws).await.unwrap()
}

async fn eval(c: &CdpClient, expr: &str) -> serde_json::Value {
    c.call("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true }))
        .await
        .unwrap()["result"]["value"]
        .clone()
}

/// Clicks are attributed to the event's own target: keyboard activation lands on the
/// focused button (at its centre, not `<html>` at 0,0), and a click whose handler replaces
/// its target is still attributed to the clicked element, which exists in the replay then.
#[tokio::test]
async fn clicks_are_attributed_to_the_event_target() {
    if find_chrome_binary().is_err() {
        return;
    }
    let page = r#"<!doctype html><title>clicks</title><body style="margin:0">
<div style="height:200px"></div>
<button id=kb style="margin-left:300px;width:120px;height:40px">Keyboard</button>
<div id=slot><button id=rr style="width:120px;height:40px">Rerender</button></div>
<script>
let n = 0;
slot.addEventListener('click', (e) => {
  if (e.target.tagName !== 'BUTTON') return;
  const b = document.createElement('button');
  b.textContent = 'Rerender ' + (++n); b.style.cssText = 'width:120px;height:40px';
  e.target.replaceWith(b);
});
</script></body>"#;
    let server = EphemeralServer::start(routes(&[("/", "text/html; charset=utf-8", page)])).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", server.base_url)),
        viewport_w: 800,
        viewport_h: 600,
        canvas_fps: 0,
        ..Default::default()
    })
    .await
    .expect("start");
    let user = user_of(&recorder).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;

    // Keyboard activation (no pointer).
    eval(&user, "document.getElementById('kb').focus()").await;
    for ty in ["keyDown", "keyUp"] {
        user.call(
            "Input.dispatchKeyEvent",
            json!({ "type": ty, "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "text": if ty == "keyDown" { "\r" } else { "" } }),
        )
        .await
        .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(400)).await;

    // A pointer click on a button its own handler replaces.
    let rect = eval(&user, "(() => { const r = document.getElementById('rr').getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; })()").await;
    let (x, y) = (rect[0].as_f64().unwrap(), rect[1].as_f64().unwrap());
    for ty in ["mousePressed", "mouseReleased"] {
        user.call("Input.dispatchMouseEvent", json!({ "type": ty, "x": x, "y": y, "button": "left", "clickCount": 1 }))
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(800)).await;
    let (archive, _) = recorder.stop_with_report().await.expect("stop");

    let clicks: Vec<(u64, &PtrEvent)> = archive
        .doc
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Ptr(p) if p.k == PtrKind::Click => Some((e.t, p)),
            _ => None,
        })
        .collect();
    assert_eq!(clicks.len(), 2, "{clicks:?}");
    let label = |p: &PtrEvent| p.label.clone().unwrap_or_default();

    let (_, kb) = clicks[0];
    assert_eq!(label(kb), "Keyboard", "{kb:?}");
    assert_eq!(kb.sel.as_deref(), Some("#kb"));
    assert!(kb.x > 300.0 && kb.y > 200.0, "keyboard click at the target's centre: {kb:?}");
    assert_eq!(kb.loc.as_ref().map(|l| l.role.as_str()), Some("button"));

    let (t, rr) = clicks[1];
    assert_eq!(label(rr), "Rerender", "{rr:?}");
    assert_eq!(rr.loc.as_ref().map(|l| l.name.as_str()), Some("Rerender"), "{rr:?}");
    let id = rr.id.expect("target id");
    let at_click = reconstruct_at(&archive.doc, t).unwrap();
    assert!(at_click.nodes.contains_key(&id), "the clicked node is in the replay at the click");
    let end = reconstruct_at(&archive.doc, archive.doc.meta.duration_ms).unwrap();
    assert!(!end.nodes.contains_key(&id), "and was replaced afterwards");
}

/// Every subresource URL in a recording is the packed asset Chrome loaded, or it is gone; a
/// `<link>` of any rel (icon, apple-touch-icon, manifest, preload) keeps none; `srcset` candidates.
/// Nothing in the file makes a replay request anything (no CSP errors in the player).
#[tokio::test]
async fn every_subresource_url_is_packed_or_removed() {
    if find_chrome_binary().is_err() {
        return;
    }
    let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'><rect width='10' height='10' fill='red'/></svg>";
    let page = r#"<!doctype html><html><head><title>urls</title>
<link rel="icon" href="/favicon-missing.ico">
<link rel="apple-touch-icon" href="/touch-missing.png">
<link rel="manifest" href="/site.webmanifest">
<link rel="preload" as="image" href="/pre.svg">
<link rel="prefetch" href="/next-page.html">
</head><body>
<img id=pic src="/pre.svg" srcset="data:image/png;base64,iVBORw0KGgo=, /never-loaded-2x.png 2x">
<a id=nav href="/elsewhere">a link</a>
</body></html>"#;
    let server = EphemeralServer::start(routes(&[
        ("/", "text/html; charset=utf-8", page),
        ("/pre.svg", "image/svg+xml", svg),
    ]))
    .await
    .unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", server.base_url)),
        viewport_w: 800,
        viewport_h: 600,
        canvas_fps: 0,
        ..Default::default()
    })
    .await
    .expect("start");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let (archive, _) = recorder.stop_with_report().await.expect("stop");

    let violations = domcast_format::verify_invariants(&archive);
    assert!(violations.is_empty(), "{violations:?}");
    let json = serde_json::to_string(&archive.doc).unwrap();
    for raw in ["favicon-missing", "touch-missing", "site.webmanifest", "next-page.html", "never-loaded-2x"] {
        if let Some(i) = json.find(raw) {
            panic!("{raw} left in the recording: ...{}...", &json[i.saturating_sub(300)..(i + 100).min(json.len())]);
        }
    }
    let end = reconstruct_at(&archive.doc, archive.doc.meta.duration_ms).unwrap();
    let attr = |sel: &str, k: &str| {
        let id = end.query_selector_all(sel).unwrap()[0];
        match end.nodes.get(&id) {
            Some(domcast_format::VNode::Element { attrs, .. }) => attrs.get(k).cloned(),
            _ => None,
        }
    };
    // A <link> loads nothing in a replay (stylesheets are inline): its URL is inert and removed,
    // even when the resource was loaded; the image itself is packed through the <img>.
    assert_eq!(attr("link[rel=preload]", "href"), None, "preload link is inert");
    assert!(attr("#pic", "src").is_some_and(|h| h.starts_with("dcast://a/")), "loaded image packed");
    assert_eq!(attr("link[rel=icon]", "href"), None, "unloaded icon href removed");
    let srcset = attr("#pic", "srcset").unwrap_or_default();
    assert!(srcset.starts_with("data:image/png;base64,iVBORw0KGgo="), "data: candidate kept whole: {srcset}");
    assert_eq!(attr("#nav", "href").as_deref(), Some("/elsewhere"), "navigation URLs load nothing and stay");
}

/// What the browser rendered is in the file: a lazy image scrolled into view during the
/// recording, and a web font referenced by a relative `url()` from an external stylesheet.
#[tokio::test]
async fn rendered_lazy_images_and_fonts_are_packed() {
    if find_chrome_binary().is_err() {
        return;
    }
    let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='40'><rect width='40' height='40' fill='green'/></svg>";
    let css = "@font-face { font-family: Probe; src: url(fonts/probe.woff2) format('woff2'); } body { font-family: Probe, serif; }";
    let page = r#"<!doctype html><html><head><title>lazy</title><link rel="stylesheet" href="/css/site.css"></head>
<body><p>text in a web font</p><div style="height:3000px"></div><img id=lazy loading="lazy" src="/img/below.svg" width=40 height=40></body></html>"#;
    let server = EphemeralServer::start(routes(&[
        ("/", "text/html; charset=utf-8", page),
        ("/css/site.css", "text/css", css),
        ("/css/fonts/probe.woff2", "font/woff2", "wOF2 placeholder bytes"),
        ("/img/below.svg", "image/svg+xml", svg),
    ]))
    .await
    .unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", server.base_url)),
        viewport_w: 800,
        viewport_h: 600,
        canvas_fps: 0,
        ..Default::default()
    })
    .await
    .expect("start");
    let user = user_of(&recorder).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    eval(&user, "window.scrollTo(0, document.body.scrollHeight)").await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let loaded = eval(&user, "document.getElementById('lazy').complete && document.getElementById('lazy').naturalWidth").await;
    let (archive, _) = recorder.stop_with_report().await.expect("stop");
    assert_eq!(loaded, json!(40), "the lazy image rendered live");

    assert!(domcast_format::verify_invariants(&archive).is_empty());
    let origin = |u: &str| archive.doc.assets.values().any(|a| a.orig_url.as_deref().is_some_and(|o| o.ends_with(u)));
    assert!(origin("/img/below.svg"), "rendered lazy image packed");
    assert!(origin("/css/fonts/probe.woff2"), "loaded font packed");
    let end = reconstruct_at(&archive.doc, archive.doc.meta.duration_ms).unwrap();
    let id = end.query_selector_all("#lazy").unwrap()[0];
    let src = match end.nodes.get(&id) {
        Some(domcast_format::VNode::Element { attrs, .. }) => attrs.get("src").cloned(),
        _ => None,
    };
    assert!(src.is_some_and(|s| s.starts_with("dcast://a/")), "lazy image references its asset");
    let events = serde_json::to_string(&archive.doc.events).unwrap();
    assert!(!events.contains("fonts/probe.woff2"), "font url() rewritten to its asset");
    assert!(events.contains("@font-face"), "the sheet is recorded");
}

/// A keyframe is the full state: each one is followed (same instant) by every canvas's pixels
/// from its one source (a key `tile` frame with tiles, else the latest `can` bitmap), and by the
/// focus with its `:focus-visible` state (`fv`) and the hover chain, so seeking past it never
/// loses canvas pixels, the keyboard focus ring or a hover (REVIEW-V1 M4).
#[tokio::test]
async fn keyframes_restate_canvas_pixels_and_focus_visible() {
    if find_chrome_binary().is_err() {
        return;
    }
    keyframes_restate(false).await;
    #[cfg(feature = "tiles")]
    keyframes_restate(true).await;
}

async fn keyframes_restate(tiles: bool) {
    let page = r#"<!doctype html><title>kf</title><body>
<canvas id=c width=40 height=20></canvas>
<button id=first>first</button> <button id=second style="margin-left:200px">second</button>
<script>const g = c.getContext('2d'); g.fillStyle = 'red'; g.fillRect(0, 0, 40, 20);</script></body>"#;
    let server = EphemeralServer::start(routes(&[("/", "text/html; charset=utf-8", page)])).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", server.base_url)),
        viewport_w: 800,
        viewport_h: 600,
        canvas_fps: 4,
        keyframe_interval_ms: 700,
        tiles,
        ..Default::default()
    })
    .await
    .expect("start");
    let user = user_of(&recorder).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    // Keyboard focus: a focus ring.
    for ty in ["keyDown", "keyUp"] {
        user.call("Input.dispatchKeyEvent", json!({ "type": ty, "key": "Tab", "code": "Tab", "windowsVirtualKeyCode": 9 }))
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(1600)).await;
    // Pointer focus: no ring.
    let rect = eval(&user, "(() => { const r = document.getElementById('second').getBoundingClientRect(); return [r.x + 5, r.y + 5]; })()").await;
    for ty in ["mousePressed", "mouseReleased"] {
        user.call(
            "Input.dispatchMouseEvent",
            json!({ "type": ty, "x": rect[0], "y": rect[1], "button": "left", "clickCount": 1 }),
        )
        .await
        .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(1600)).await;
    // Hover: the pointer comes to rest on the first button.
    let at = eval(&user, "(() => { const r = document.getElementById('first').getBoundingClientRect(); return [r.x + 5, r.y + 5]; })()").await;
    user.call("Input.dispatchMouseEvent", json!({ "type": "mouseMoved", "x": at[0], "y": at[1] }))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1600)).await;
    let (archive, _) = recorder.stop_with_report().await.expect("stop");

    let end = reconstruct_at(&archive.doc, archive.doc.meta.duration_ms).unwrap();
    let id_of = |sel: &str| end.query_selector_all(sel).unwrap()[0];
    let (canvas, first, second) = (id_of("#c"), id_of("#first"), id_of("#second"));
    let events = &archive.doc.events;
    // The canvas's pixels, from exactly one source.
    let pixels = |e: &domcast_format::DcastEvent| match &e.payload {
        EventPayload::Can(c) => !tiles && c.id == canvas,
        EventPayload::Tile(t) => tiles && t.id == canvas && t.key,
        _ => false,
    };
    let other_source = events.iter().any(|e| match &e.payload {
        EventPayload::Can(c) => tiles && c.id == canvas,
        EventPayload::Tile(t) => !tiles && t.id == canvas,
        _ => false,
    });
    assert!(!other_source, "tiles={tiles}: the canvas has one pixel source");
    let first_can = events.iter().position(pixels).expect("a canvas frame");
    let later_kfs: Vec<u64> = events[first_can..].iter().filter(|e| matches!(e.payload, EventPayload::Kf(_))).map(|e| e.t).collect();
    assert!(later_kfs.len() >= 2, "refresh keyframes after the canvas frame: {later_kfs:?}");
    for t in &later_kfs {
        assert!(events.iter().any(|e| e.t == *t && pixels(e)), "tiles={tiles}: keyframe at {t} re-states the canvas");
    }
    let focus: Vec<(u64, Option<u32>, Option<bool>)> = events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Ptr(p) if p.focus.is_some() => Some((e.t, p.focus, p.fv)),
            _ => None,
        })
        .collect();
    assert!(focus.iter().any(|f| f.1 == Some(first) && f.2 == Some(true)), "keyboard focus is visible: {focus:?}");
    assert!(focus.iter().any(|f| f.1 == Some(second) && f.2.is_none()), "pointer focus is not: {focus:?}");
    for t in later_kfs.iter().filter(|t| focus.iter().any(|f| f.0 < **t)) {
        assert!(focus.iter().any(|f| f.0 == *t), "keyframe at {t} re-states the focus");
    }
    let hovers: Vec<(u64, Vec<u32>)> = events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Ptr(p) => p.hover.clone().map(|h| (e.t, h)),
            _ => None,
        })
        .collect();
    let hovered = hovers.iter().find(|h| h.1.first() == Some(&first)).expect("the first button is hovered").0;
    let after: Vec<&u64> = later_kfs.iter().filter(|t| **t > hovered).collect();
    assert!(!after.is_empty(), "keyframes after the hover: {later_kfs:?}");
    for t in after {
        assert!(
            hovers.iter().any(|h| h.0 == *t && h.1.first() == Some(&first)),
            "keyframe at {t} re-states the hover chain: {hovers:?}"
        );
    }
}

/// The recorded window scroll equals the live page's at the same instants: after each wheel
/// gesture settles, live `scrollY` is sampled and the recording's scroll at that instant must
/// match. `DOMCAST_SCROLL_URL` points it at a real site (e.g. https://news.ycombinator.com/).
#[tokio::test]
async fn recorded_scroll_matches_the_live_page_at_rest() {
    if find_chrome_binary().is_err() {
        return;
    }
    let rows: String = (0..300).map(|i| format!("<p style='margin:0;height:24px'>row {i}</p>")).collect();
    let page = format!("<!doctype html><title>scroll</title><body style='margin:0'>{rows}</body>");
    let server = EphemeralServer::start(routes(&[("/", "text/html; charset=utf-8", &page)])).await.unwrap();
    let url = std::env::var("DOMCAST_SCROLL_URL").unwrap_or_else(|_| format!("{}/", server.base_url));
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(url),
        viewport_w: 1280,
        viewport_h: 800,
        canvas_fps: 0,
        ..Default::default()
    })
    .await
    .expect("start");
    let user = user_of(&recorder).await;
    let started = std::time::Instant::now();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let mut samples = Vec::new();
    for delta in [500, 700, -300] {
        user.call("Input.dispatchMouseEvent", json!({ "type": "mouseWheel", "x": 640, "y": 400, "deltaX": 0, "deltaY": delta }))
            .await
            .unwrap();
        // At rest: the same value twice, 200 ms apart.
        let mut last = json!(null);
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let y = eval(&user, "scrollY").await;
            if y == last {
                break;
            }
            last = y;
        }
        samples.push((started.elapsed().as_millis() as u64, last.as_f64().unwrap()));
        tokio::time::sleep(Duration::from_millis(800)).await;
    }
    let (archive, _) = recorder.stop_with_report().await.expect("stop");
    let scrolls: Vec<(u64, f64)> = archive
        .doc
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Scr(s) if s.id == 0 => Some((e.t, s.y)),
            EventPayload::Kf(k) => Some((e.t, k.frame.scroll[1])),
            _ => None,
        })
        .collect();
    let mut at_rest: Vec<f64> = samples.iter().map(|s| s.1).collect();
    // A gesture that cannot scroll further (page end) leaves the same rest position.
    at_rest.dedup();
    // Every rest position is a recorded state, in order, and the last one is the final state.
    let mut it = scrolls.iter().map(|s| s.1);
    for y in &at_rest {
        assert!(it.any(|r| (r - y).abs() < 1.0), "rest position {y} not recorded in order: {scrolls:?} (live {samples:?})");
    }
    assert!((scrolls.last().unwrap().1 - at_rest.last().unwrap()).abs() < 1.0, "{scrolls:?} vs {samples:?}");
}

/// Only animations on the document timeline are timed: a scroll-driven one (`animation-timeline:
/// scroll()`) follows its scroller's offset, which is recorded state, so it is never in `anims`.
#[tokio::test]
async fn scroll_driven_animations_are_not_timed() {
    if find_chrome_binary().is_err() {
        return;
    }
    let page = r#"<!doctype html><title>anims</title><style>
@keyframes spin{to{transform:rotate(360deg)}} @keyframes reveal{from{opacity:0}to{opacity:1}}
#t{width:50px;height:50px;background:#000;animation:spin 2s linear infinite}
#s{width:200px;height:100px;overflow:auto;animation:reveal linear both;animation-timeline:scroll(self)}
#s div{height:500px}
</style><body><div id=t></div><div id=s><div></div></div></body>"#;
    let server = EphemeralServer::start(routes(&[("/", "text/html; charset=utf-8", page)])).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", server.base_url)),
        viewport_w: 800,
        viewport_h: 600,
        canvas_fps: 0,
        ..Default::default()
    })
    .await
    .expect("start");
    let user = user_of(&recorder).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    eval(&user, "document.getElementById('s').scrollTop = 200").await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let (archive, _) = recorder.stop_with_report().await.expect("stop");
    let mut names = Vec::new();
    for e in &archive.doc.events {
        match &e.payload {
            EventPayload::Kf(k) => names.extend(k.frame.anims.iter().map(|a| a.1.clone())),
            EventPayload::Mut(m) => names.extend(m.anim.iter().map(|a| a.1.clone())),
            _ => {}
        }
    }
    assert!(names.iter().any(|n| n == "spin"), "time-based animation not recorded: {names:?}");
    assert!(!names.iter().any(|n| n == "reveal"), "scroll-driven animation timed: {names:?}");
}

/// Focus is state: a focus is recorded as the element, a blur as the document (`focus: 0`), so a
/// pointer event without `focus` (it says nothing about focus) is never mistaken for a blur.
#[tokio::test]
async fn blur_is_recorded_as_the_document() {
    if find_chrome_binary().is_err() {
        return;
    }
    let page = "<!doctype html><title>focus</title><body style='margin:8px'><input id=a style='width:150px;height:20px'><input id=b></body>";
    let server = EphemeralServer::start(routes(&[("/", "text/html; charset=utf-8", page)])).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", server.base_url)),
        viewport_w: 800,
        viewport_h: 600,
        canvas_fps: 0,
        ..Default::default()
    })
    .await
    .expect("start");
    let user = user_of(&recorder).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    // Click into #a, then on the empty page (a blur), as a person does.
    for (x, y) in [(40, 18), (400, 400)] {
        for ty in ["mousePressed", "mouseReleased"] {
            user.call("Input.dispatchMouseEvent", json!({ "type": ty, "x": x, "y": y, "button": "left", "clickCount": 1 }))
                .await
                .unwrap();
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    let (archive, _) = recorder.stop_with_report().await.expect("stop");
    let focus: Vec<u32> = archive
        .doc
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Ptr(p) => p.focus,
            _ => None,
        })
        .collect();
    assert!(focus.len() >= 2 && focus[focus.len() - 2] != 0 && focus[focus.len() - 1] == 0, "focus then blur: {focus:?}");
}

/// 8 kHz mono 8-bit PCM WAV of `secs` seconds (a quiet tone).
fn wav(secs: u32) -> Vec<u8> {
    let n = 8000 * secs;
    let mut b = Vec::new();
    b.extend(b"RIFF");
    b.extend((36 + n).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(8000u32.to_le_bytes());
    b.extend(8000u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(8u16.to_le_bytes());
    b.extend(b"data");
    b.extend(n.to_le_bytes());
    b.extend((0..n).map(|i| 128u8.wrapping_add(((i / 8) % 2 * 16) as u8)));
    b
}

/// Media with a fetchable source: its bytes are packed and its playback is recorded as `media`
/// state (full state per event; a `time` sample after every keyframe; drift samples while
/// playing), matching the live element.
#[tokio::test]
async fn media_playback_is_recorded_as_state() {
    if find_chrome_binary().is_err() {
        return;
    }
    let page = r#"<!doctype html><title>media</title><body><audio id=a src="/tone.wav" muted preload="auto" controls></audio></body>"#;
    let mut r = routes(&[("/", "text/html; charset=utf-8", page)]);
    r.insert("/tone.wav".into(), ("audio/wav".into(), wav(4)));
    let server = EphemeralServer::start(r).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", server.base_url)),
        viewport_w: 800,
        viewport_h: 600,
        canvas_fps: 0,
        keyframe_interval_ms: 900,
        ..Default::default()
    })
    .await
    .expect("start");
    let user = user_of(&recorder).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    // A user gesture, like a real click on play.
    let played = user
        .call(
            "Runtime.evaluate",
            json!({ "expression": "document.getElementById('a').play().then(() => 'ok', (e) => String(e))", "awaitPromise": true, "returnByValue": true, "userGesture": true }),
        )
        .await
        .unwrap();
    assert_eq!(played["result"]["value"], "ok");
    tokio::time::sleep(Duration::from_millis(2200)).await;
    let paused_at = eval(&user, "(() => { const a = document.getElementById('a'); a.pause(); return a.currentTime; })()").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    eval(&user, "document.getElementById('a').currentTime = 0.5").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Where the seek landed live (a source without range support is not seekable: 0).
    let seeked_to = eval(&user, "document.getElementById('a').currentTime").await.as_f64().unwrap();
    tokio::time::sleep(Duration::from_millis(900)).await;
    let (archive, _) = recorder.stop_with_report().await.expect("stop");

    let end = reconstruct_at(&archive.doc, archive.doc.meta.duration_ms).unwrap();
    let id = end.query_selector_all("#a").unwrap()[0];
    let src = match end.nodes.get(&id) {
        Some(domcast_format::VNode::Element { attrs, .. }) => attrs.get("src").cloned(),
        _ => None,
    };
    assert!(src.is_some_and(|s| s.starts_with("dcast://a/")), "media bytes packed and referenced");
    let media: Vec<(u64, domcast_format::MediaEvent)> = archive
        .doc
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Media(m) if m.id == id => Some((e.t, m.clone())),
            _ => None,
        })
        .collect();
    use domcast_format::MediaKind as K;
    let of = |k: K| media.iter().filter(move |(_, m)| m.k == k).collect::<Vec<_>>();
    assert!(of(K::Play).iter().any(|(_, m)| !m.p), "{media:?}");
    let paused_at = paused_at.as_f64().unwrap();
    assert!(of(K::Pause).iter().any(|(_, m)| m.p && (m.ct - paused_at).abs() < 0.1), "pause at {paused_at}: {media:?}");
    assert!(of(K::Seeked).iter().any(|(_, m)| m.p && (m.ct - seeked_to).abs() < 0.05), "seek to {seeked_to}: {media:?}");
    let play_t = of(K::Play)[0].0;
    let pause_t = of(K::Pause)[0].0;
    assert!(of(K::Time).iter().any(|(t, m)| *t > play_t && *t < pause_t && !m.p), "drift samples while playing: {media:?}");
    let first = media[0].0;
    for e in archive.doc.events.iter().filter(|e| e.t > first && matches!(e.payload, EventPayload::Kf(_))) {
        assert!(media.iter().any(|(t, m)| *t == e.t && m.k == K::Time), "keyframe at {} has a media sample", e.t);
    }
    assert!(domcast_format::verify_invariants(&archive).is_empty());
}

/// M17: URLs in CSS strings (`image-set("…")`) follow the same rule as `url(…)`: the image
/// Chrome rendered is packed and referenced; one it never loaded is emptied; verify agrees.
#[tokio::test]
async fn image_set_urls_are_packed_or_removed() {
    if find_chrome_binary().is_err() {
        return;
    }
    let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'><rect width='20' height='20' fill='blue'/></svg>";
    let page = r#"<!doctype html><title>image-set</title><style>
.shown { width: 40px; height: 40px; background-image: image-set("/set.svg" 1x); }
.never { background-image: -webkit-image-set("http://localhost:1/never.png" 1x); }
</style><body><div class="shown"></div></body>"#;
    let server = EphemeralServer::start(routes(&[("/", "text/html; charset=utf-8", page), ("/set.svg", "image/svg+xml", svg)]))
        .await
        .unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", server.base_url)),
        viewport_w: 800,
        viewport_h: 600,
        canvas_fps: 0,
        ..Default::default()
    })
    .await
    .expect("start");
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let (archive, _) = recorder.stop_with_report().await.expect("stop");
    assert!(domcast_format::verify_invariants(&archive).is_empty(), "{:?}", domcast_format::verify_invariants(&archive));
    let events = serde_json::to_string(&archive.doc.events).unwrap();
    assert!(!events.contains("never.png") && !events.contains("/set.svg"), "raw URLs left");
    assert!(events.contains(r#"image-set(\"dcast://a/"#), "rendered image-set image packed");
}

/// A change inside an out-of-process frame nested in another one (A > B cross-site > C back on
/// A's site) reaches the replay through C's own events, and never counts as drift: C's owner
/// element lives in B's document, so the page-level owner is B's iframe.
#[tokio::test]
async fn nested_oopif_changes_are_recorded_without_drift() {
    if find_chrome_binary().is_err() {
        return;
    }
    let c_page = "<!doctype html><body><p id=c>c0</p><script>let n=0;setInterval(()=>{document.getElementById('c').textContent='c'+(++n)},250)</script></body>";
    let a_server = EphemeralServer::start(routes(&[("/c", "text/html; charset=utf-8", c_page)])).await.unwrap();
    let b_page = format!("<!doctype html><body><p>b</p><iframe src=\"{}/c\" width=200 height=80></iframe></body>", a_server.base_url);
    let b_server = EphemeralServer::start(routes(&[("/b", "text/html; charset=utf-8", &b_page)])).await.unwrap();
    let b_url = format!("{}/b", b_server.base_url.replace("127.0.0.1", "localhost"));
    let a_page = format!("<!doctype html><title>nested</title><body><p>a</p><iframe src=\"{b_url}\" width=400 height=200></iframe></body>");
    let top = EphemeralServer::start(routes(&[("/", "text/html; charset=utf-8", &a_page)])).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", top.base_url)),
        viewport_w: 800,
        viewport_h: 600,
        canvas_fps: 0,
        ..Default::default()
    })
    .await
    .expect("start");
    tokio::time::sleep(Duration::from_millis(3500)).await;
    let (archive, report) = recorder.stop_with_report().await.expect("stop");
    let mut seen = std::collections::BTreeSet::new();
    for e in &archive.doc.events {
        let j = serde_json::to_string(e).unwrap();
        let mut rest = j.as_str();
        while let Some(i) = rest.find("\"c") {
            let tail = &rest[i + 2..];
            let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() && tail[digits.len()..].starts_with('"') {
                seen.insert(digits.parse::<u32>().unwrap());
            }
            rest = &rest[i + 2..];
        }
    }
    assert_eq!(report.reads.drift, 0, "{:?}", report.reads);
    assert!(seen.len() >= 6, "nested frame states recorded: {seen:?} reads {:?}", report.reads);
}

/// Cross-site navigations in one recording (HN -> GitHub -> Wikipedia: each a renderer swap)
/// are separate documents: a keyframe, an epoch and a `nav` each, the self-check passes, no
/// drift, and the file replays clean in the player. Needs the network: DOMCAST_LIVE_SITES=1.
#[tokio::test]
async fn cross_site_navigations_are_separate_documents() {
    if std::env::var("DOMCAST_LIVE_SITES").as_deref() != Ok("1") || find_chrome_binary().is_err() {
        return;
    }
    let urls = ["https://news.ycombinator.com/", "https://github.com/", "https://en.wikipedia.org/wiki/Web_browser"];
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(urls[0].into()),
        viewport_w: 1280,
        viewport_h: 800,
        canvas_fps: 0,
        ..Default::default()
    })
    .await
    .expect("start");
    let user = user_of(&recorder).await;
    for url in &urls[1..] {
        let kf0 = recorder.session().read_stats().await.keyframes;
        user.call("Page.navigate", json!({ "url": url })).await.unwrap();
        // The new document's keyframe (liveness guard only).
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while recorder.session().read_stats().await.keyframes == kf0 && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }
    let (archive, report) = recorder.stop_with_report().await.expect("stop");
    let pages: Vec<&str> = archive.doc.meta.pages.iter().map(|p| p.url.as_str()).collect();
    eprintln!("pages {pages:?} reads {:?}", report.reads);
    assert!(pages.len() >= 3, "{pages:?}");
    for (p, host) in pages.iter().zip(["news.ycombinator.com", "github.com", "wikipedia.org"]) {
        assert!(p.contains(host), "{pages:?}");
    }
    let epochs: std::collections::BTreeSet<u32> = archive
        .doc
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Kf(k) => Some(k.epoch),
            _ => None,
        })
        .collect();
    assert!(epochs.len() >= 3, "a new epoch per document: {epochs:?}");
    let navs = archive.doc.events.iter().filter(|e| matches!(e.payload, EventPayload::Nav(_))).count();
    assert!(navs >= 2, "nav events: {navs}");
    assert!(report.self_check.unwrap().ok);
    assert_eq!(report.reads.drift, 0, "{:?}", report.reads);
    assert!(domcast_format::verify_invariants(&archive).is_empty(), "{:?}", domcast_format::verify_invariants(&archive));
    let bytes = archive.encode().unwrap();
    let browser = domcast_cdp::verify_in_browser(&archive, &bytes, include_str!("../../domcast-cli/assets/player.min.js")).await.unwrap();
    assert!(browser.passed, "{browser:?}");
}

/// Hover is state: what is under a still pointer changes when the page swaps the element there
/// or scrolls, and the recording re-reads it then (REVIEW-V1 M5, core.rs hover probe): no move
/// is needed, and moves faster than a hit test are never left without their hover.
#[tokio::test]
async fn hover_is_reread_under_a_still_pointer() {
    if find_chrome_binary().is_err() {
        return;
    }
    let rows: String = (0..60).map(|i| format!("<div id=r{i} style='height:40px'>row {i}</div>")).collect();
    let page = format!(
        r#"<!doctype html><title>hover</title><body style="margin:0"><div id=slot><div id=a style="height:40px">A</div></div>{rows}
<script>
window.swap = () => {{ const b = document.createElement('div'); b.id = 'b'; b.style.height = '40px'; b.textContent = 'B'; a.replaceWith(b); }};
</script></body>"#
    );
    let server = EphemeralServer::start(routes(&[("/", "text/html; charset=utf-8", &page)])).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", server.base_url)),
        viewport_w: 800,
        viewport_h: 600,
        ..Default::default()
    })
    .await
    .expect("start");
    let user = user_of(&recorder).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    user.call("Input.dispatchMouseEvent", json!({ "type": "mouseMoved", "x": 20, "y": 20 }))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    eval(&user, "swap()").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    eval(&user, "scrollTo(0, 400)").await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let (archive, _) = recorder.stop_with_report().await.expect("stop");
    let end = reconstruct_at(&archive.doc, archive.doc.meta.duration_ms).unwrap();
    let id_of = |sel: &str| end.query_selector_all(sel).unwrap()[0];
    let hovered: Vec<u32> = archive
        .doc
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Ptr(p) => p.hover.as_ref().and_then(|h| h.first().copied()),
            _ => None,
        })
        .collect();
    let (b, r9) = (id_of("#b"), id_of("#r9"));
    assert!(hovered.contains(&b), "the swapped-in element is hovered without a move: {hovered:?}");
    // Scrolled 400 px under y=20: row 9 (rows start at 40 px: 40 + 9 * 40 = 400..440 holds 420).
    assert_eq!(hovered.last(), Some(&r9), "the scrolled-in row is hovered without a move: {hovered:?}");
}

/// What a test sees of the recording as it is made: the values recorded so far and the number
/// of state reads completed.
#[derive(Clone, Default)]
struct Reads(std::sync::Arc<std::sync::Mutex<(u64, Vec<String>)>>);

impl domcast_cdp::engine::Tap for Reads {
    fn on_event(&mut self, e: &domcast_format::DcastEvent) {
        if let EventPayload::Inp(i) = &e.payload
            && let Some(v) = &i.val
        {
            self.0.lock().unwrap().1.push(v.clone());
        }
    }
    fn on_asset(&mut self, _: &str, _: &str, _: &[u8]) {}
    fn on_end(&mut self, _: &domcast_format::DcastMeta, _: Option<&(u32, domcast_format::FrameSnapshot)>) {}
    fn on_read_result(&mut self, _: u64, done: bool) {
        if done {
            self.0.lock().unwrap().0 += 1;
        }
    }
}

/// Values set by script raise no event: every state read reads every form field, so a value a
/// field holds when a read begins is recorded by that read (REVIEW-V1 M6, priv-repro type.html:
/// `input.value` set 14 times over 1.7 s). A value the page replaced before any read began was
/// in the field at no read, and no recording of state can show it: the test sets each value and
/// then waits for a read that began after it, so what it checks does not depend on how fast the
/// reads come (under load a read can take longer than the page's 120 ms between values).
#[tokio::test]
async fn script_set_values_are_recorded_by_the_next_read() {
    if find_chrome_binary().is_err() {
        return;
    }
    let page = r#"<!doctype html><title>t</title><input id="a"><textarea id="b"></textarea>"#;
    let server = EphemeralServer::start(routes(&[("/", "text/html; charset=utf-8", page)])).await.unwrap();
    let reads = Reads::default();
    let recorder = CdpRecorder::start_with_tap(
        RecordOpts { url: Some(format!("{}/", server.base_url)), viewport_w: 800, viewport_h: 600, ..Default::default() },
        Some(Box::new(reads.clone())),
    )
    .await
    .expect("start");
    let user = user_of(&recorder).await;
    let s = "ABCDEFGHIJKLMN";
    for n in 1..=s.len() {
        let (field, v) = (if n % 2 == 0 { "b" } else { "a" }, &s[..n]);
        eval(&user, &format!("{field}.value = {v:?}")).await;
        // Reads run one at a time: the second to complete from now began after the value was set.
        let after = reads.0.lock().unwrap().0;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while reads.0.lock().unwrap().0 < after + 2 {
            assert!(tokio::time::Instant::now() < deadline, "the recorder completed no state read in 20 s");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let vals = reads.0.lock().unwrap().1.clone();
        assert!(vals.iter().any(|x| x == v), "{field}.value = {v:?} held at a read is recorded by it: {vals:?}");
    }
    let (archive, _) = recorder.stop_with_report().await.expect("stop");
    let end = reconstruct_at(&archive.doc, archive.doc.meta.duration_ms).unwrap();
    let field_val = |sel: &str| {
        let id = end.query_selector_all(sel).unwrap()[0];
        archive.doc.events.iter().rev().find_map(|e| match &e.payload {
            EventPayload::Inp(i) if i.id == id => i.val.clone(),
            _ => None,
        })
    };
    assert_eq!(field_val("#a").as_deref(), Some(&s[..13]), "the file ends with #a's last value");
    assert_eq!(field_val("#b").as_deref(), Some(s), "the file ends with #b's last value");
}

/// A stylesheet edited through the CSSOM before the recorder attached is recorded as the CSSOM
/// has it: the source text is compared with the live rules one by one (`cssText`), not by count
/// (an edited declaration keeps the count; REVIEW-V1 M7).
#[tokio::test]
async fn cssom_edits_made_before_attach_are_recorded() {
    if find_chrome_binary().is_err() {
        return;
    }
    let page = r#"<!doctype html><title>cssom</title><style id=s>p { color: rgb(0, 0, 255); }</style><p>text</p>
<script>document.getElementById('s').sheet.cssRules[0].style.color = 'rgb(255, 0, 0)';</script>"#;
    let server = EphemeralServer::start(routes(&[("/", "text/html; charset=utf-8", page)])).await.unwrap();
    let chrome = domcast_cdp::launch_chrome(&domcast_cdp::ChromeLaunchOpts { initial_url: Some(format!("{}/", server.base_url)), ..Default::default() })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    let recorder = CdpRecorder::start(RecordOpts { cdp_endpoint: Some(chrome.http_base_url()), ..Default::default() }).await.expect("attach");
    tokio::time::sleep(Duration::from_millis(600)).await;
    let (archive, _) = recorder.stop_with_report().await.expect("stop");
    chrome.shutdown().await;
    let json = serde_json::to_string(&archive.doc).unwrap();
    assert!(json.contains("rgb(255, 0, 0)"), "the CSSOM's rule, not the source's");
    assert!(!json.contains("rgb(0, 0, 255)"), "the overwritten source rule is not shown");
}
