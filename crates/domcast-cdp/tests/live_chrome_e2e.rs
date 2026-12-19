//! Live headless-Chrome tests for the engine-first recorder (skipped when Chrome is missing).
//! In sandboxed CI where Chrome's own sandbox cannot start, set `CHROME_NO_SANDBOX=1`.
#![cfg(feature = "native")]

use domcast_cdp::{
    CdpClient, CdpRecorder, EphemeralServer, GuideOpts, RecordOpts, RenderOpts, VideoFormat,
    export_markdown_guide, fetch_json_list, find_chrome_binary, render_video, verify_in_browser,
};
use domcast_format::{EventPayload, FLAG_SANITIZED, NavKind, PtrKind, reconstruct_at, verify_invariants};
use serde_json::json;
use std::collections::HashMap;
use std::process::Command;
use std::time::Duration;
use tempfile::TempDir;

/// The player plus its lazily loaded tiles/media module, inlined as the CLI does.
const PLAYER_MIN_JS: &str = concat!(
    include_str!("../../domcast-cli/assets/media.min.js"),
    "\n",
    include_str!("../../domcast-cli/assets/player.min.js")
);

fn has_ffmpeg() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn site() -> HashMap<String, (String, Vec<u8>)> {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" rx="12" fill="#2563eb"/></svg>"##.to_vec();
    // 1x1 PNG, referenced relatively from the *stylesheet* (resolves against /css/).
    let png = vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
        0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
        0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
        0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
        0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    let css = br#"body { margin: 0; font-family: sans-serif; background: #0f172a; color: #f8fafc; }
.card { padding: 24px; background-image: url(img/dot.png); }
.logo { width: 48px; height: 48px; }"#
        .to_vec();
    let page1 = br#"<!doctype html>
<html><head><meta charset="utf-8"><title>Engine Page 1</title>
<link rel="stylesheet" href="/css/site.css">
<style id="dyn-style">.base { color: red; }</style>
</head><body>
<div class="card">
  <img class="logo" src="/logo.svg" alt="Logo">
  <h1 id="title">Hello Engine Capture</h1>
  <p id="status">Count: 0</p>
  <button id="btn" style="position:absolute;left:40px;top:220px;width:160px;height:40px">Increment</button>
  <input id="name" style="position:absolute;left:40px;top:280px;width:160px;height:30px">
  <div id="host"></div>
  <ul id="list"></ul>
  <canvas id="c" width="120" height="40"></canvas>
</div>
<script>
  const ctx = document.getElementById('c').getContext('2d');
  ctx.fillStyle = '#38bdf8'; ctx.fillRect(0, 0, 120, 40);
  let n = 0;
  document.getElementById('btn').addEventListener('click', () => {
    n++; document.getElementById('status').textContent = 'Count: ' + n;
  });
  const sr = document.getElementById('host').attachShadow({ mode: 'closed' });
  sr.innerHTML = '<span class="secret">inside closed shadow</span>';
  const shadowSheet = new CSSStyleSheet();
  shadowSheet.replaceSync('.secret { color: lime; }');
  sr.adoptedStyleSheets = [shadowSheet];
</script>
</body></html>"#
        .to_vec();
    let page2 = br#"<!doctype html><html><head><title>Engine Page 2</title></head>
<body><h2 id="second">Second page</h2></body></html>"#
        .to_vec();

    let mut routes = HashMap::new();
    routes.insert("/".into(), ("text/html; charset=utf-8".into(), page1));
    routes.insert("/page2".into(), ("text/html; charset=utf-8".into(), page2));
    routes.insert("/css/site.css".into(), ("text/css".into(), css));
    routes.insert("/css/img/dot.png".into(), ("image/png".into(), png));
    routes.insert("/logo.svg".into(), ("image/svg+xml".into(), svg));
    routes
}

/// A second CDP client on the recorded page, acting as the "user".
async fn driver(port: u16, target_id: &str) -> CdpClient {
    let targets = fetch_json_list(&format!("http://127.0.0.1:{port}")).await.unwrap();
    let ws = targets
        .iter()
        .find(|t| t.id == target_id)
        .and_then(|t| t.web_socket_debugger_url.clone())
        .expect("recorded page target");
    CdpClient::connect(&ws).await.unwrap()
}

async fn eval(c: &CdpClient, expr: &str) -> serde_json::Value {
    c.eval_json(None, expr, true, Duration::from_secs(5)).await.unwrap()
}

async fn click(c: &CdpClient, x: f64, y: f64) {
    for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
        c.call(
            "Input.dispatchMouseEvent",
            json!({ "type": kind, "x": x, "y": y, "button": "left", "clickCount": 1 }),
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn live_engine_first_record_verify_render_guide() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping live Chrome test: Chrome binary not found");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let server = EphemeralServer::start(site()).await.unwrap();

    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", server.base_url)),
        viewport_w: 800,
        viewport_h: 600,
        trace: true,
        canvas_fps: 4,
        ..Default::default()
    })
    .await
    .expect("start CdpRecorder");

    let user = driver(recorder.debug_port().unwrap(), recorder.target_id().unwrap()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    // CSSOM edits (no text change in the DOM), a constructed sheet, and a parser-free subtree.
    eval(&user, r#"
        document.getElementById('dyn-style').sheet.insertRule('.late { color: blue; }', 1);
        const doc = new CSSStyleSheet(); doc.replaceSync('h1 { outline: 3px solid orange; }');
        document.adoptedStyleSheets = [doc];
        document.getElementById('list').innerHTML = '<li>alpha</li><li>beta <b>bold</b></li>';
        console.log('engine test log');
    "#).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    click(&user, 120.0, 240.0).await; // #btn
    click(&user, 120.0, 295.0).await; // #name
    user.call("Input.insertText", json!({ "text": "hello" })).await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;

    let mark_t = recorder
        .mark("before-nav", Some("Form filled"), Some("#btn"), None)
        .await
        .expect("mark");

    user.call("Page.navigate", json!({ "url": format!("{}/page2", server.base_url) }))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let archive = recorder.stop().await.expect("stop CdpRecorder");
    server.shutdown();

    // Container-level guarantees.
    assert!(archive.flags & FLAG_SANITIZED != 0);
    let violations = verify_invariants(&archive);
    assert!(violations.is_empty(), "invariant violations: {violations:?}");
    let doc = &archive.doc;
    assert!(doc.assets.values().any(|a| a.mime == "image/png"), "css background image packed");
    assert!(doc.assets.values().any(|a| a.mime.starts_with("image/svg")), "svg packed");

    // Page 1 state at the marker, rebuilt purely from the recorded kf/mut events.
    let vd = reconstruct_at(doc, mark_t).expect("reconstruct page 1");
    let html = vd.to_html(vd.root_id, 64);
    assert!(html.contains("Count: 1"), "click effect recorded: {html}");
    assert!(html.contains("alpha") && html.contains("bold"), "dynamic subtree recorded");
    assert!(html.contains("inside closed shadow"), "closed shadow DOM pierced");
    assert!(html.contains(".late"), "insertRule captured from CSSOM: {html}");
    assert!(html.contains("dcast://a/"), "stylesheet url() rewritten to packed asset");
    assert!(!html.contains("site.css"), "<link> replaced by engine stylesheet text");
    let sheets: Vec<&str> = vd.sheets.values().map(|s| s.css.as_str()).collect();
    assert!(sheets.iter().any(|c| c.contains("outline")), "document adopted sheet: {sheets:?}");
    assert!(sheets.iter().any(|c| c.contains("lime")), "shadow adopted sheet: {sheets:?}");
    assert!(
        vd.inputs.values().any(|i| i.val.as_deref() == Some("hello")),
        "typed value captured: {:?}",
        vd.inputs
    );

    // Interaction + multi-page timeline.
    let clicks: Vec<_> = doc
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Ptr(p) if p.k == PtrKind::Click => Some(p.clone()),
            _ => None,
        })
        .collect();
    let btn_click = clicks
        .iter()
        .find(|p| p.sel.as_deref() == Some("#btn"))
        .unwrap_or_else(|| panic!("click target resolved: {clicks:?}"));
    // Clicked at (120,240) on a 160x40 button at (40,220): 50% across, 50% down.
    assert_eq!((btn_click.tx, btn_click.ty), (Some(0.5), Some(0.5)), "{btn_click:?}");
    let loc = btn_click.loc.as_ref().expect("click locator");
    assert_eq!((loc.role.as_str(), loc.name.as_str(), loc.css.as_str()), ("button", "Increment", "#btn"), "{loc:?}");
    // Canvas pixels are a video tile from the engine's screencast (not a page-JS snapshot).
    assert!(
        doc.events.iter().any(|e| matches!(&e.payload, EventPayload::Tile(t) if t.key && t.codec.as_deref().is_some_and(|c| c.starts_with("vp09.")))),
        "canvas tile key frame"
    );
    assert!(!doc.events.iter().any(|e| matches!(&e.payload, EventPayload::Can(_))), "no `can` snapshots with tiles on");
    let page1_kf = doc
        .events
        .iter()
        .find_map(|e| match &e.payload {
            EventPayload::Kf(kf) if kf.epoch == 0 => Some(kf.frame.clone()),
            _ => None,
        })
        .unwrap();
    let canvas_id = reconstruct_at(doc, 0).unwrap().query_selector_all("#c").unwrap()[0];
    assert!(page1_kf.opaque.contains(&canvas_id), "canvas marked opaque: {:?}", page1_kf.opaque);
    assert!(doc.events.iter().any(|e| matches!(&e.payload, EventPayload::Log(l) if l.text.contains("engine test log"))));
    assert!(doc.meta.markers.iter().any(|m| m.name == "before-nav" && m.target_id.is_some()));
    assert!(doc.events.iter().any(|e| matches!(&e.payload, EventPayload::Nav(n) if n.kind == NavKind::Load && n.epoch == 1)));
    assert_eq!(doc.meta.pages.len(), 2, "pages: {:?}", doc.meta.pages);
    let end = reconstruct_at(doc, doc.meta.duration_ms).expect("reconstruct page 2");
    assert_eq!(end.epoch, 1);
    assert!(end.to_html(end.root_id, 32).contains("Second page"));

    // Replay in a real browser via player.min.js.
    let bytes = archive.encode().unwrap();
    std::fs::write(tmp.path().join("live.dcast"), &bytes).unwrap();
    let report = verify_in_browser(&archive, &bytes, PLAYER_MIN_JS).await.expect("verify_in_browser");
    assert!(report.passed, "browser verify failed: {report:?}");

    let md_path = tmp.path().join("guide.md");
    let guide = export_markdown_guide(
        &archive,
        &bytes,
        &GuideOpts {
            output_md: md_path.clone(),
            player_js: PLAYER_MIN_JS.to_string(),
            crop_pad: 24,
        },
    )
    .await
    .expect("export_markdown_guide");
    assert!(guide.steps >= 1);
    assert!(guide.assets_dir.join("step-01.png").is_file());

    if has_ffmpeg() {
        let mp4 = tmp.path().join("live.mp4");
        let rep = render_video(
            &archive,
            &bytes,
            &RenderOpts {
                output_path: mp4.clone(),
                format: VideoFormat::Mp4,
                fps: 10,
                width: Some(640),
                height: Some(480),
                dpr: Some(1.0),
                wrapper_html: None,
                player_js: PLAYER_MIN_JS.to_string(),
                max_duration_ms: Some(1000),
            },
        )
        .await
        .expect("render_video mp4");
        assert!(rep.frames >= 1);
        assert_eq!(&std::fs::read(&mp4).unwrap()[4..8], b"ftyp");
    }
}

/// A cross-site iframe runs in its own renderer (OOPIF): the page's DOM domain cannot see into
/// it. It must still be recorded as real DOM (own target session, same state reads), nested
/// under its `<iframe>`, including a nested frame and changes after load, and self-verify.
#[tokio::test]
async fn live_cross_site_iframe_is_recorded_as_dom() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping live Chrome test: Chrome binary not found");
        return;
    }
    // Child site: served on `localhost` (a different site from the parent's 127.0.0.1).
    let mut child_routes = HashMap::new();
    child_routes.insert(
        "/child".to_string(),
        (
            "text/html; charset=utf-8".to_string(),
            br#"<!doctype html><html><head><style>.c{color:rgb(200,0,0)}</style></head><body>
<p class="c" id="msg">hello from the child site</p><iframe id="inner" src="/inner"></iframe>
<script>addEventListener('load',()=>setTimeout(()=>{document.getElementById('msg').textContent='child updated after load';fetch('/done')},300));</script>
</body></html>"#
                .to_vec(),
        ),
    );
    child_routes.insert(
        "/inner".to_string(),
        ("text/html; charset=utf-8".to_string(), br#"<!doctype html><body><b>nested inner frame</b></body>"#.to_vec()),
    );
    child_routes.insert("/done".to_string(), ("text/plain".to_string(), b"ok".to_vec()));
    let child = EphemeralServer::start(child_routes).await.unwrap();
    let child_url = child.base_url.replace("127.0.0.1", "localhost");

    let mut parent_routes = HashMap::new();
    parent_routes.insert(
        "/".to_string(),
        (
            "text/html; charset=utf-8".to_string(),
            format!(r#"<!doctype html><html><head><title>Parent</title></head><body><h1>Parent page</h1>
<iframe id="x" src="{child_url}/child" width="600" height="300"></iframe></body></html>"#)
            .into_bytes(),
        ),
    );
    let parent = EphemeralServer::start(parent_routes).await.unwrap();

    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", parent.base_url)),
        viewport_w: 900,
        viewport_h: 600,
        canvas_fps: 0,
        ..Default::default()
    })
    .await
    .expect("start");
    // Wait for the child's own signal (loaded, nested frame in, text changed), not a fixed time.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !child.requests().iter().any(|r| r.path == "/done") {
        assert!(std::time::Instant::now() < deadline, "the child page never finished: {:?}", child.requests());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (archive, report) = recorder.stop_with_report().await.expect("stop");
    parent.shutdown();
    child.shutdown();

    let check = report.self_check.expect("self-check ran");
    assert!(check.ok, "replay drifted: {check:?}");
    assert!(verify_invariants(&archive).is_empty());
    let end = reconstruct_at(&archive.doc, archive.doc.meta.duration_ms).unwrap();
    let html = end.to_html(end.root_id, 64);
    let frame = report.final_frame.expect("final frame");
    let tree = serde_json::to_string(&frame.tree).unwrap();
    assert!(tree.contains("child updated after load"), "OOPIF content + its change recorded");
    assert!(tree.contains("nested inner frame"), "nested frame inside the OOPIF recorded");
    assert!(tree.contains("rgb(200,0,0)") || tree.contains("rgb(200, 0, 0)"), "OOPIF stylesheet recorded");
    assert!(html.contains("Parent page"));
    // The change reaches the timeline after the first keyframe (as a diff, or in a refresh
    // keyframe, depending on when it was read).
    assert!(
        archive.doc.events.iter().skip(1).any(|e| matches!(&e.payload, EventPayload::Mut(_) | EventPayload::Kf(_))
            && serde_json::to_string(e).unwrap().contains("child updated after load")),
        "the child's change is on the timeline"
    );

    // And it replays in the player.
    let bytes = archive.encode().unwrap();
    let report = verify_in_browser(&archive, &bytes, PLAYER_MIN_JS).await.expect("verify_in_browser");
    assert!(report.passed, "browser verify failed: {report:?}");
}
