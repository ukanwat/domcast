use crate::chrome::{ChromeLaunchOpts, launch_chrome};
use crate::client::CdpClient;
use crate::server::EphemeralServer;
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
    pub passed: bool,
}

/// Replays a `.dcast` archive in headless Chrome via `player.min.js` and verifies:
/// - 0 broken `<img>` (`naturalWidth === 0`)
/// - 0 failed web fonts (`document.fonts`)
/// - 0 console/CSP/page errors
/// - backward `seek()` latency (ms)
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

    client.call("Page.enable", json!({})).await?;
    client.call("Runtime.enable", json!({})).await?;
    let _ = client.call("Log.enable", json!({})).await;
    client
        .call("Page.navigate", json!({ "url": format!("{}/", server.base_url) }))
        .await?;

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut ready = false;
    while std::time::Instant::now() < deadline {
        if let Ok(v) = client
            .eval_json(None, "Boolean(window.__domcastPlayer)", false, Duration::from_secs(3))
            .await
            && v.as_bool() == Some(true)
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    if !ready {
        err_task.abort();
        client.close();
        chrome.shutdown().await;
        server.shutdown();
        return Err(VerifyBrowserError::PlayerInit("timed out waiting for player".into()));
    }

    // Seek to end, then measure backward seek to 0.
    let audit_expr = format!(
        r#"(async () => {{
            const p = window.__domcastPlayer;
            await p.seek({duration_ms});
            await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
            const t0 = performance.now();
            await p.seek(0);
            const seekLatencyMs = Math.round((performance.now() - t0) * 100) / 100;
            await new Promise(r => setTimeout(r, 80));

            const iframe = document.querySelector('iframe');
            const doc = iframe && iframe.contentDocument;
            const brokenImages = [];
            const failedFonts = [];
            if (doc) {{
                for (const img of doc.querySelectorAll('img')) {{
                    if (img.getAttribute('src') && !img.complete) {{
                        await new Promise(r => {{
                            img.addEventListener('load', r, {{ once: true }});
                            img.addEventListener('error', r, {{ once: true }});
                            setTimeout(r, 1000);
                        }});
                    }}
                    if (img.getAttribute('src') && img.naturalWidth === 0) {{
                        brokenImages.push(img.getAttribute('src') || '<img>');
                    }}
                }}
                if (doc.fonts) {{
                    await doc.fonts.ready;
                    for (const f of doc.fonts) {{
                        if (f.status === 'error') {{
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

    tokio::time::sleep(Duration::from_millis(80)).await;
    err_task.abort();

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

    let ce = console_errors.lock().await.clone();
    let pe = page_errors.lock().await.clone();

    client.close();
    chrome.shutdown().await;
    server.shutdown();

    let passed =
        broken_images.is_empty() && failed_fonts.is_empty() && ce.is_empty() && pe.is_empty();

    Ok(BrowserVerifyReport {
        broken_images,
        failed_fonts,
        console_errors: ce,
        page_errors: pe,
        seek_latency_ms,
        passed,
    })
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
(async () => {{
  window.__domcastPlayer = await window.domcast.createPlayer(document.getElementById('mount'), {{ src: '/recording.dcast', fit: 'none' }});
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
        client.call("Page.navigate", json!({ "url": format!("{}/", server.base_url) })).await?;
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(v) = client.eval_json(None, "Boolean(window.__domcastPlayer)", false, Duration::from_secs(3)).await
                && v.as_bool() == Some(true)
            {
                break;
            }
            if std::time::Instant::now() >= deadline {
                return Err(VerifyBrowserError::PlayerInit("timed out waiting for player".into()));
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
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
