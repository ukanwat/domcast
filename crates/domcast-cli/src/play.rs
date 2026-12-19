use crate::assets::{MEDIA_MIN_JS, PLAYER_LIVE_MIN_JS, PLAYER_MIN_JS};
use crate::error::CliError;
use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, Uri, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use futures_util::stream;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::sync::broadcast;

#[derive(Clone)]
struct PlayState {
    dcast_path: PathBuf,
    wrapper_path: Option<PathBuf>,
    reload_tx: broadcast::Sender<()>,
    watch: bool,
}

/// Starts an Axum local preview server with optional live-reload SSE when `.dcast` or wrapper changes.
pub async fn run_play_server(
    dcast_path: PathBuf,
    wrapper_path: Option<PathBuf>,
    port: u16,
    open_browser: bool,
    watch: bool,
) -> Result<(), CliError> {
    let (reload_tx, _) = broadcast::channel::<()>(32);

    if watch {
        let tx = reload_tx.clone();
        let dp = dcast_path.clone();
        let wp = wrapper_path.clone();
        tokio::spawn(async move {
            let mut last_dcast = file_mtime(&dp);
            let mut last_wrap = wp.as_ref().and_then(file_mtime);
            let mut tick = tokio::time::interval(Duration::from_millis(350));
            loop {
                tick.tick().await;
                let cur_d = file_mtime(&dp);
                let cur_w = wp.as_ref().and_then(file_mtime);
                if cur_d != last_dcast || cur_w != last_wrap {
                    last_dcast = cur_d;
                    last_wrap = cur_w;
                    let _ = tx.send(());
                }
            }
        });
    }

    let state = Arc::new(PlayState {
        dcast_path,
        wrapper_path,
        reload_tx,
        watch,
    });

    let app = Router::new()
        .route("/", get(serve_index))
        .route("/player.min.js", get(serve_player_js))
        .route("/media.min.js", get(serve_media_js))
        .route("/recording.dcast", get(serve_dcast))
        .route("/events", get(serve_sse))
        // The wrapper's own files (scripts, styles, images) are served from its directory.
        .fallback(get(serve_wrapper_file))
        .with_state(state);

    let bind_addr = format!("127.0.0.1:{port}");
    let listener = tokio::net::TcpListener::bind(&bind_addr).await.map_err(|e| {
        CliError::bad_args(
            "BIND_FAILED",
            format!("Failed to bind preview server on {bind_addr}: {e}"),
            "Try a different --port.",
        )
    })?;
    let local_addr = listener.local_addr().map_err(|e| {
        CliError::bad_args("BIND_FAILED", format!("Failed to read local addr: {e}"), "")
    })?;
    let url = format!("http://{local_addr}");
    eprintln!("domcast preview serving at {url} (Ctrl+C to stop)");

    if open_browser {
        open_url_in_browser(&url);
    }

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|e| CliError::bad_args("SERVER_ERROR", format!("Preview server error: {e}"), ""))?;
    Ok(())
}

async fn serve_index(State(state): State<Arc<PlayState>>) -> Response {
    let reload_snippet = if state.watch {
        r#"<script>
try {
  const es = new EventSource('/events');
  es.onmessage = () => location.reload();
} catch (_) {}
</script>"#
    } else {
        ""
    };

    if let Some(ref wp) = state.wrapper_path {
        match tokio::fs::read_to_string(wp).await {
            Ok(mut html) => {
                if !reload_snippet.is_empty() {
                    if let Some(idx) = html.rfind("</body>") {
                        html.insert_str(idx, reload_snippet);
                    } else {
                        html.push_str(reload_snippet);
                    }
                }
                Html(html).into_response()
            }
            Err(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to read wrapper HTML: {e}"),
            )
                .into_response(),
        }
    } else {
        let title = state
            .dcast_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("recording.dcast");
        let html = format!(
            r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>{title} — domcast</title>
<style>
  html,body{{margin:0;padding:0;height:100%;background:#0d0f14;color:#f3f4f6;font:14px/1.5 ui-sans-serif,system-ui,sans-serif}}
  .wrap{{display:flex;flex-direction:column;height:100vh;padding:16px;gap:12px;box-sizing:border-box}}
  domcast-player{{flex:1;min-height:0;width:100%;border:1px solid #262b38;border-radius:8px}}
</style>
<script src="/player.min.js"></script>
</head>
<body>
<div class="wrap">
  <domcast-player src="/recording.dcast" controls copy-mode search></domcast-player>
</div>
{reload_snippet}
</body>
</html>"#
        );
        Html(html).into_response()
    }
}

async fn serve_wrapper_file(State(state): State<Arc<PlayState>>, uri: Uri) -> Response {
    let dir = state.wrapper_path.as_deref().and_then(|w| w.parent()).map(|d| if d.as_os_str().is_empty() { std::path::Path::new(".") } else { d });
    let path = dir.and_then(|d| crate::wrapper::local_file(d, uri.path()));
    let Some(path) = path else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    match tokio::fs::read(&path).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, content_type(&path)), (header::CACHE_CONTROL, "no-store")], bytes).into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

fn content_type(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        _ => "application/octet-stream",
    }
}

async fn serve_player_js() -> Response {
    (
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
        PLAYER_MIN_JS,
    )
        .into_response()
}

async fn serve_media_js() -> Response {
    (
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
        MEDIA_MIN_JS,
    )
        .into_response()
}

async fn serve_dcast(State(state): State<Arc<PlayState>>) -> Response {
    match tokio::fs::read(&state.dcast_path).await {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, "application/octet-stream"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => (
            StatusCode::NOT_FOUND,
            format!("Failed to read recording: {e}"),
        )
            .into_response(),
    }
}

async fn serve_sse(
    State(state): State<Arc<PlayState>>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let rx = state.reload_tx.subscribe();
    let s = stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(()) => return Some((Ok(Event::default().data("reload")), rx)),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(s).keep_alive(KeepAlive::default())
}

fn file_mtime(path: &PathBuf) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

fn open_url_in_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", url])
        .spawn();
}

/// `domcast play ws://...`: a local page with the live player connected to the stream.
pub async fn run_live_viewer(ws_url: String, port: u16, open_browser: bool) -> Result<(), CliError> {
    let src = serde_json::to_string(&ws_url).unwrap_or_default();
    let html = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>domcast live</title>
<style>
  html,body{{margin:0;padding:0;height:100%;background:#0d0f14;color:#f3f4f6;font:14px/1.5 ui-sans-serif,system-ui,sans-serif}}
  .wrap{{display:flex;flex-direction:column;height:100vh;padding:16px;gap:8px;box-sizing:border-box}}
  domcast-player{{flex:1;min-height:0;width:100%;border:1px solid #262b38;border-radius:8px}}
  #stats{{font:12px ui-monospace,monospace;color:#9ca3af}}
</style>
<script src="/player-live.min.js"></script>
</head>
<body>
<div class="wrap">
  <domcast-player id="p" controls></domcast-player>
  <div id="stats"></div>
</div>
<script>
const el = document.getElementById("p");
el.setAttribute("src", {src});
setInterval(() => {{
  const p = el.player;
  if (!p || !p.liveStats) return;
  const s = p.liveStats();
  document.getElementById("stats").textContent =
    `latency p50 ${{s.latencyMs.p50.toFixed(0)}} ms, p95 ${{s.latencyMs.p95.toFixed(0)}} ms · ${{(s.bytesPerSec / 1024).toFixed(1)}} KB/s · ${{s.eventsPerSec.toFixed(1)}} ev/s · rtt ${{s.rttMs.toFixed(0)}} ms · seq ${{s.lastSeq}}${{s.ended ? " · ended" : s.connected ? "" : " · reconnecting"}}`;
}}, 500);
</script>
</body>
</html>"#
    );
    let app = Router::new()
        .route("/", get(move || async move { Html(html) }))
        .route(
            "/player-live.min.js",
            get(|| async { ([(header::CONTENT_TYPE, "application/javascript; charset=utf-8")], PLAYER_LIVE_MIN_JS) }),
        )
        // Loaded next to the player when the page has canvas, video tiles or media.
        .route(
            "/media.min.js",
            get(|| async { ([(header::CONTENT_TYPE, "application/javascript; charset=utf-8")], MEDIA_MIN_JS) }),
        );
    let bind_addr = format!("127.0.0.1:{port}");
    let listener = tokio::net::TcpListener::bind(&bind_addr).await.map_err(|e| {
        CliError::bad_args("BIND_FAILED", format!("Failed to bind viewer on {bind_addr}: {e}"), "Try a different --port.")
    })?;
    let local = listener
        .local_addr()
        .map_err(|e| CliError::bad_args("BIND_FAILED", format!("Failed to read local addr: {e}"), ""))?;
    let url = format!("http://{local}");
    eprintln!("domcast live viewer for {ws_url} at {url} (Ctrl+C to stop)");
    if open_browser {
        open_url_in_browser(&url);
    }
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|e| CliError::bad_args("SERVER_ERROR", format!("Viewer server error: {e}"), ""))?;
    Ok(())
}
