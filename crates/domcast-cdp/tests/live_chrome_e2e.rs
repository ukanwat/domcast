use domcast_cdp::{
    CdpRecorder, EphemeralServer, RecordOpts, RenderOpts, VideoFormat, export_markdown_guide,
    find_chrome_binary, render_video, verify_in_browser,
};
use domcast_format::{FLAG_SANITIZED, verify_invariants};
use std::collections::HashMap;
use std::process::Command;
use std::time::Duration;
use tempfile::TempDir;

const PLAYER_MIN_JS: &str = include_str!("../../domcast-cli/assets/player.min.js");

fn has_ffmpeg() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[tokio::test]
async fn live_headless_chrome_record_verify_render_guide() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping live Chrome test: Chrome binary not found");
        return;
    }

    let tmp = TempDir::new().unwrap();

    // Serve a real multi-page site with external CSS, SVG image, and interactive canvas.
    let svg_icon = br##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64"><rect width="64" height="64" rx="12" fill="#2563eb"/><circle cx="32" cy="32" r="16" fill="#fff"/></svg>"##.to_vec();
    let css = br#"
body { margin: 0; font-family: system-ui, -apple-system, sans-serif; background: #0f172a; color: #f8fafc; padding: 32px; }
.card { max-width: 560px; margin: 0 auto; background: #1e293b; border: 1px solid #334155; border-radius: 12px; padding: 24px; }
.logo { width: 48px; height: 48px; }
button { background: #2563eb; color: #fff; border: 0; padding: 10px 16px; border-radius: 8px; cursor: pointer; font-weight: 600; }
button:hover { background: #1d4ed8; }
"#.to_vec();
    let page1 = br#"<!doctype html>
<html>
<head>
  <meta charset="utf-8">
  <title>Domcast Live E2E Page 1</title>
  <link rel="stylesheet" href="/style.css">
</head>
<body>
  <div class="card">
    <img class="logo" src="/logo.svg" alt="Logo">
    <h1 id="title">Hello Live Capture</h1>
    <p id="status">Count: 0</p>
    <button id="btn">Increment</button>
    <canvas id="c" width="200" height="60" style="display:block;margin-top:16px;border-radius:8px"></canvas>
  </div>
  <script>
    const ctx = document.getElementById('c').getContext('2d');
    ctx.fillStyle = '#38bdf8';
    ctx.fillRect(0, 0, 200, 60);
    ctx.fillStyle = '#0f172a';
    ctx.font = 'bold 16px sans-serif';
    ctx.fillText('LIVE CANVAS', 40, 36);
    let n = 0;
    document.getElementById('btn').addEventListener('click', () => {
      n++;
      document.getElementById('status').textContent = 'Count: ' + n;
    });
  </script>
</body>
</html>"#.to_vec();

    let mut routes = HashMap::new();
    routes.insert("/".into(), ("text/html; charset=utf-8".into(), page1));
    routes.insert("/style.css".into(), ("text/css; charset=utf-8".into(), css));
    routes.insert("/logo.svg".into(), ("image/svg+xml".into(), svg_icon));
    let server = EphemeralServer::start(routes).await.unwrap();

    // 1. Record live page via CdpRecorder.
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/", server.base_url)),
        viewport_w: 800,
        viewport_h: 600,
        dpr: 1.0,
        trace: true,
        headless: true,
        canvas_fps: 2,
        ..Default::default()
    })
    .await
    .expect("start CdpRecorder");

    tokio::time::sleep(Duration::from_millis(700)).await;
    let mark_t = recorder
        .mark("hero-loaded", Some("Hero screen loaded"), Some("#btn"), None)
        .await
        .expect("inject mark");
    assert!(mark_t <= 10_000);

    tokio::time::sleep(Duration::from_millis(500)).await;
    let archive = recorder.stop().await.expect("stop CdpRecorder");
    server.shutdown();

    // 2. Assert structural invariants & zero unresolved external URLs.
    assert!((archive.flags & FLAG_SANITIZED) != 0, "must set FLAG_SANITIZED");
    let violations = verify_invariants(&archive);
    assert!(
        violations.is_empty(),
        "expected 0 invariant violations, got: {violations:?}"
    );
    assert!(
        !archive.doc.assets.is_empty(),
        "expected captured offline assets (svg/canvas)"
    );
    assert!(
        !archive.doc.meta.markers.is_empty(),
        "expected injected marker to be recorded"
    );

    let dcast_bytes = archive.encode().expect("encode .dcast");
    let dcast_path = tmp.path().join("live.dcast");
    std::fs::write(&dcast_path, &dcast_bytes).unwrap();

    // 3. Verify live replay in headless Chrome via player.min.js.
    let report = verify_in_browser(&archive, &dcast_bytes, PLAYER_MIN_JS)
        .await
        .expect("verify_in_browser");
    assert!(
        report.passed,
        "browser verify failed: {report:?}"
    );
    assert!(report.broken_images.is_empty(), "broken imgs: {:?}", report.broken_images);
    assert!(report.failed_fonts.is_empty(), "failed fonts: {:?}", report.failed_fonts);
    assert!(report.console_errors.is_empty(), "console errors: {:?}", report.console_errors);
    assert!(report.page_errors.is_empty(), "page errors: {:?}", report.page_errors);

    // 4. Export Markdown SOP guide.
    let md_path = tmp.path().join("guide.md");
    let guide_rep = export_markdown_guide(
        &archive,
        &dcast_bytes,
        &domcast_cdp::GuideOpts {
            output_md: md_path.clone(),
            player_js: PLAYER_MIN_JS.to_string(),
            crop_pad: 24,
        },
    )
    .await
    .expect("export_markdown_guide");
    assert!(guide_rep.steps >= 1);
    assert!(md_path.is_file());
    assert!(guide_rep.assets_dir.join("step-01.png").is_file());

    // 5. Render deterministic MP4 via headless Chrome + ffmpeg.
    if has_ffmpeg() {
        let mp4_path = tmp.path().join("live.mp4");
        let render_rep = render_video(
            &archive,
            &dcast_bytes,
            &RenderOpts {
                output_path: mp4_path.clone(),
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
        assert!(render_rep.frames >= 1);
        assert!(render_rep.bytes > 1000);
        let mp4_bytes = std::fs::read(&mp4_path).unwrap();
        assert_eq!(&mp4_bytes[4..8], b"ftyp", "output should be a valid MP4 container");
    }
}
