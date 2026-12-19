use crate::chrome::{ChromeLaunchOpts, launch_chrome};
use crate::client::CdpClient;
use crate::server::EphemeralServer;
use base64::Engine;
use domcast_format::{DcastArchive, EventPayload, PtrKind};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum GuideError {
    #[error(transparent)]
    Chrome(#[from] crate::chrome::ChromeError),
    #[error(transparent)]
    Cdp(#[from] crate::client::CdpError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("player failed to initialize: {0}")]
    PlayerInit(String),
}

#[derive(Debug, Clone)]
pub struct GuideOpts {
    pub output_md: PathBuf,
    pub player_js: String,
    pub crop_pad: u32,
}

#[derive(Debug, Clone)]
pub struct GuideReport {
    pub markdown_path: PathBuf,
    pub assets_dir: PathBuf,
    pub steps: usize,
}

struct GuideStep {
    t_ms: u64,
    heading: String,
    detail: String,
    selector: Option<String>,
}

/// Exports a `.dcast` recording into a Markdown SOP document with crisp step screenshots
/// saved in `<stem>_assets/step-NN.png`.
pub async fn export_markdown_guide(
    archive: &DcastArchive,
    dcast_bytes: &[u8],
    opts: &GuideOpts,
) -> Result<GuideReport, GuideError> {
    let steps = collect_steps(archive);
    let stem = opts
        .output_md
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("guide");
    let parent = opts
        .output_md
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let assets_dir_name = format!("{stem}_assets");
    let assets_dir = parent.join(&assets_dir_name);
    std::fs::create_dir_all(&assets_dir)?;

    let w = archive.doc.meta.viewport.w.max(320);
    let h = archive.doc.meta.viewport.h.max(240);
    let html = format!(
        r#"<!doctype html>
<html>
<head><meta charset="utf-8"><style>
html, body {{ margin: 0; padding: 0; width: {w}px; height: {h}px; overflow: hidden; background: #fff; }}
#mount {{ width: {w}px; height: {h}px; }}
</style><script src="/player.min.js"></script></head>
<body><div id="mount"></div><script>
(async () => {{
  const player = await window.domcast.createPlayer(document.getElementById('mount'), {{
    src: '/recording.dcast', fit: 'contain', syncAnimations: true
  }});
  await player.seek(0);
  await document.fonts.ready;
  window.__domcastPlayer = player;
}})();
</script></body></html>"#
    );

    let mut routes: HashMap<String, (String, Vec<u8>)> = HashMap::new();
    routes.insert("/".into(), ("text/html; charset=utf-8".into(), html.into_bytes()));
    routes.insert(
        "/player.min.js".into(),
        ("application/javascript; charset=utf-8".into(), opts.player_js.clone().into_bytes()),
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
        .ok_or_else(|| GuideError::PlayerInit("no page target found".into()))?;

    let client = CdpClient::connect(&ws_url).await?;
    client.call("Page.enable", json!({})).await?;
    client.call("Runtime.enable", json!({})).await?;
    client
        .call(
            "Emulation.setDeviceMetricsOverride",
            json!({ "width": w, "height": h, "deviceScaleFactor": 1, "mobile": false }),
        )
        .await?;
    client
        .call("Page.navigate", json!({ "url": format!("{}/", server.base_url) }))
        .await?;

    // Wait for player ready.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut ready = false;
    while std::time::Instant::now() < deadline {
        if let Ok(v) = client
            .eval_json(
                None,
                "Boolean(window.__domcastPlayer)",
                false,
                Duration::from_secs(3),
            )
            .await
            && v.as_bool() == Some(true)
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    if !ready {
        client.close();
        chrome.shutdown().await;
        server.shutdown();
        return Err(GuideError::PlayerInit("player timed out".into()));
    }

    let mut md = String::new();
    let title = if archive.doc.meta.title.trim().is_empty() {
        "Step-by-Step Guide"
    } else {
        archive.doc.meta.title.trim()
    };
    md.push_str(&format!("# {title}\n\n"));
    if !archive.doc.meta.url.is_empty() {
        md.push_str(&format!("Source: {}\n\n", archive.doc.meta.url));
    }

    for (idx, step) in steps.iter().enumerate() {
        let step_num = idx + 1;
        let seek_expr = format!(
            "(async () => {{ await window.__domcastPlayer.seek({}); await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))); }})()",
            step.t_ms
        );
        let _ = client
            .eval_json(None, &seek_expr, true, Duration::from_secs(10))
            .await;

        let clip = if let Some(ref sel) = step.selector {
            let sel_json = serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".into());
            let rect_expr = format!(
                "(() => {{ const r = window.__domcastPlayer.rect({sel_json}); return r && r.visible ? r.screen : null; }})()"
            );
            client
                .eval_json(None, &rect_expr, false, Duration::from_secs(3))
                .await
                .ok()
                .and_then(|v| {
                    let rx = v.get("x")?.as_f64()?;
                    let ry = v.get("y")?.as_f64()?;
                    let rw = v.get("w")?.as_f64()?;
                    let rh = v.get("h")?.as_f64()?;
                    if rw < 4.0 || rh < 4.0 {
                        return None;
                    }
                    let pad = opts.crop_pad as f64;
                    let x = (rx - pad).max(0.0);
                    let y = (ry - pad).max(0.0);
                    let cw = (rw + pad * 2.0).min((w as f64) - x);
                    let ch = (rh + pad * 2.0).min((h as f64) - y);
                    Some(json!({ "x": x, "y": y, "width": cw, "height": ch, "scale": 1 }))
                })
        } else {
            None
        };

        let mut shot_params = json!({ "format": "png" });
        if let Some(c) = clip {
            shot_params["clip"] = c;
        }

        let shot = client
            .call_with_timeout(None, "Page.captureScreenshot", shot_params, Duration::from_secs(10))
            .await?;
        let img_name = format!("step-{step_num:02}.png");
        if let Some(b64) = shot.get("data").and_then(|d| d.as_str())
            && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64)
        {
            std::fs::write(assets_dir.join(&img_name), bytes)?;
        }

        md.push_str(&format!(
            "## {step_num}. {}\n\n",
            step.heading
        ));
        if !step.detail.is_empty() {
            md.push_str(&format!("{}\n\n", step.detail));
        }
        md.push_str(&format!(
            "![Step {step_num}: {}]({assets_dir_name}/{img_name})\n\n",
            step.heading
        ));
    }

    client.close();
    chrome.shutdown().await;
    server.shutdown();

    std::fs::write(&opts.output_md, md)?;
    Ok(GuideReport {
        markdown_path: opts.output_md.clone(),
        assets_dir,
        steps: steps.len(),
    })
}

fn collect_steps(archive: &DcastArchive) -> Vec<GuideStep> {
    let mut steps = Vec::new();
    for ev in &archive.doc.events {
        match &ev.payload {
            EventPayload::Mark(m) => {
                let heading = m
                    .label
                    .clone()
                    .unwrap_or_else(|| m.name.replace(['-', '_'], " "));
                steps.push(GuideStep {
                    t_ms: ev.t,
                    heading,
                    detail: format!("Timestamp: {:.2}s", ev.t as f64 / 1000.0),
                    selector: m.sel.clone(),
                });
            }
            EventPayload::Ptr(p) if p.k == PtrKind::Click => {
                let target = p
                    .label
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .or(p.sel.as_deref())
                    .unwrap_or("element");
                steps.push(GuideStep {
                    t_ms: ev.t,
                    heading: format!("Click \"{target}\""),
                    detail: format!(
                        "Timestamp: {:.2}s ({:.0}, {:.0})",
                        ev.t as f64 / 1000.0,
                        p.x,
                        p.y
                    ),
                    selector: p.sel.clone(),
                });
            }
            EventPayload::Nav(nav) => {
                let heading = if nav.title.trim().is_empty() {
                    format!("Open {}", nav.url)
                } else {
                    format!("Navigate to {}", nav.title.trim())
                };
                steps.push(GuideStep {
                    t_ms: ev.t,
                    heading,
                    detail: format!("URL: {} ({:.2}s)", nav.url, ev.t as f64 / 1000.0),
                    selector: None,
                });
            }
            _ => {}
        }
    }
    if steps.is_empty() {
        steps.push(GuideStep {
            t_ms: 0,
            heading: "Initial State".into(),
            detail: format!("URL: {}", archive.doc.meta.url),
            selector: None,
        });
    }
    steps
}
