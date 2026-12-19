use crate::chrome::{ChromeLaunchOpts, launch_chrome};
use crate::client::CdpClient;
use crate::server::EphemeralServer;
use base64::Engine;
use domcast_format::DcastArchive;
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

#[derive(Debug, Error)]
pub enum RenderError {
    #[error(transparent)]
    Chrome(#[from] crate::chrome::ChromeError),
    #[error(transparent)]
    Cdp(#[from] crate::client::CdpError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("ffmpeg not found on PATH. Install ffmpeg to export video/GIF.")]
    FfmpegNotFound,
    #[error("ffmpeg exited with status {code}: {stderr}")]
    FfmpegFailed { code: i32, stderr: String },
    #[error("unsupported render output format: {0}")]
    UnsupportedFormat(String),
    #[error("player failed to initialize: {0}")]
    PlayerInit(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoFormat {
    Mp4,
    Webm,
    Gif,
}

impl VideoFormat {
    pub fn from_path(path: &Path) -> Option<Self> {
        match path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("mp4") => Some(VideoFormat::Mp4),
            Some("webm") => Some(VideoFormat::Webm),
            Some("gif") => Some(VideoFormat::Gif),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RenderOpts {
    pub output_path: PathBuf,
    pub format: VideoFormat,
    pub fps: u32,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub dpr: Option<f64>,
    pub wrapper_html: Option<String>,
    pub player_js: String,
    pub max_duration_ms: Option<u64>,
}

/// Renders a `.dcast` archive deterministically frame-by-frame via headless Chrome
/// (`window.__domcastRender(ms)` or `<domcast-player>`) piped directly into `ffmpeg`.
pub async fn render_video(
    archive: &DcastArchive,
    dcast_bytes: &[u8],
    opts: &RenderOpts,
) -> Result<RenderReport, RenderError> {
    if opts.fps == 0 {
        return Err(RenderError::UnsupportedFormat("fps must be >= 1".into()));
    }
    ensure_ffmpeg_exists()?;

    let width = opts.width.unwrap_or(archive.doc.meta.viewport.w).max(2);
    let height = opts.height.unwrap_or(archive.doc.meta.viewport.h).max(2);
    // libx264 yuv420p requires even dimensions.
    let even_w = if width % 2 == 1 { width + 1 } else { width };
    let even_h = if height % 2 == 1 { height + 1 } else { height };
    let dpr = opts.dpr.unwrap_or(archive.doc.meta.viewport.dpr);

    let duration_ms = archive
        .doc
        .computed_duration_ms()
        .max(archive.doc.meta.duration_ms);
    let duration_ms = match opts.max_duration_ms {
        Some(cap) => duration_ms.min(cap),
        None => duration_ms,
    };
    let total_frames = ((duration_ms as f64 / 1000.0) * opts.fps as f64)
        .ceil()
        .max(1.0) as u64;

    // Build ephemeral static server serving player.min.js, recording.dcast, and HTML shell.
    let html = match &opts.wrapper_html {
        Some(custom) => custom.clone(),
        None => default_render_html(even_w, even_h),
    };
    let mut routes: HashMap<String, (String, Vec<u8>)> = HashMap::new();
    routes.insert("/".into(), ("text/html; charset=utf-8".into(), html.into_bytes()));
    routes.insert(
        "/index.html".into(),
        ("text/html; charset=utf-8".into(), opts.wrapper_html.clone().unwrap_or_else(|| default_render_html(even_w, even_h)).into_bytes()),
    );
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
        viewport_w: even_w,
        viewport_h: even_h,
        initial_url: Some("about:blank".into()),
        // The browser's own DPR, not only emulated (see the recorder's launch flags).
        extra_args: if dpr != 1.0 { vec![format!("--force-device-scale-factor={dpr}")] } else { Vec::new() },
        ..Default::default()
    })
    .await?;

    let targets = chrome.page_targets().await?;
    let ws_url = targets
        .iter()
        .find(|t| t.target_type == "page" && t.web_socket_debugger_url.is_some())
        .and_then(|t| t.web_socket_debugger_url.clone())
        .ok_or_else(|| RenderError::PlayerInit("no page target in headless Chrome".into()))?;

    let client = CdpClient::connect(&ws_url).await?;
    client.call("Page.enable", json!({})).await?;
    client.call("Runtime.enable", json!({})).await?;
    client
        .call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": even_w,
                "height": even_h,
                "deviceScaleFactor": dpr,
                "mobile": false,
            }),
        )
        .await?;

    let target_url = format!("{}/", server.base_url);
    client.call("Page.navigate", json!({ "url": target_url })).await?;

    wait_for_player_ready(&client, Duration::from_secs(20)).await?;

    // Optional temp audio track extraction for muxing into MP4/WebM.
    let audio_temp = extract_first_audio_temp(archive)?;

    if let Some(parent) = opts.output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let mut ffmpeg = spawn_ffmpeg(
        opts.format,
        opts.fps,
        &opts.output_path,
        audio_temp.as_ref().map(|(t, start_ms)| (t.path(), *start_ms)),
    )?;
    let mut stdin = ffmpeg
        .stdin
        .take()
        .ok_or_else(|| RenderError::FfmpegFailed {
            code: -1,
            stderr: "failed to open ffmpeg stdin".into(),
        })?;

    for i in 0..total_frames {
        let t_ms = ((i as f64) * 1000.0 / (opts.fps as f64)).round() as u64;
        let seek_expr = format!(
            r#"(async () => {{
                if (typeof window.__domcastRender === 'function') {{
                    await window.__domcastRender({t_ms});
                }} else if (window.__domcastPlayer) {{
                    await window.__domcastPlayer.seek({t_ms});
                }} else {{
                    const el = document.querySelector('domcast-player');
                    if (el && el.player) await el.player.seek({t_ms});
                }}
                await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
                return true;
            }})()"#
        );
        let _ = client
            .eval_json(None, &seek_expr, true, Duration::from_secs(10))
            .await?;

        let shot = client
            .call_with_timeout(
                None,
                "Page.captureScreenshot",
                json!({ "format": "png", "captureBeyondViewport": false }),
                Duration::from_secs(15),
            )
            .await?;
        let b64 = shot
            .get("data")
            .and_then(|d| d.as_str())
            .ok_or_else(|| RenderError::PlayerInit("captureScreenshot returned empty data".into()))?;
        let png = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| RenderError::PlayerInit(format!("invalid base64 screenshot: {e}")))?;

        stdin.write_all(&png).await?;
    }
    stdin.flush().await?;
    drop(stdin);

    let output = ffmpeg.wait_with_output().await?;
    client.close();
    chrome.shutdown().await;
    server.shutdown();

    if !output.status.success() {
        return Err(RenderError::FfmpegFailed {
            code: output.status.code().unwrap_or(-1),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }

    let bytes = std::fs::metadata(&opts.output_path)?.len();
    Ok(RenderReport {
        output_path: opts.output_path.clone(),
        frames: total_frames,
        duration_ms,
        fps: opts.fps,
        width: even_w,
        height: even_h,
        bytes,
    })
}

#[derive(Debug, Clone)]
pub struct RenderReport {
    pub output_path: PathBuf,
    pub frames: u64,
    pub duration_ms: u64,
    pub fps: u32,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
}

fn ensure_ffmpeg_exists() -> Result<(), RenderError> {
    let ok = std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(RenderError::FfmpegNotFound)
    }
}

fn spawn_ffmpeg(
    format: VideoFormat,
    fps: u32,
    output_path: &Path,
    audio: Option<(&Path, u64)>,
) -> Result<tokio::process::Child, RenderError> {
    let mut cmd = Command::new("ffmpeg");
    cmd.arg("-y")
        .arg("-f")
        .arg("image2pipe")
        .arg("-vcodec")
        .arg("png")
        .arg("-framerate")
        .arg(fps.to_string())
        .arg("-i")
        .arg("-");

    if let Some((audio_path, start_ms)) = audio
        && format != VideoFormat::Gif
    {
        if start_ms > 0 {
            cmd.arg("-itsoffset")
                .arg(format!("{:.3}", start_ms as f64 / 1000.0));
        }
        cmd.arg("-i").arg(audio_path);
    }

    match format {
        VideoFormat::Mp4 => {
            cmd.arg("-c:v")
                .arg("libx264")
                .arg("-preset")
                .arg("fast")
                .arg("-crf")
                .arg("20")
                .arg("-pix_fmt")
                .arg("yuv420p")
                .arg("-movflags")
                .arg("+faststart");
            if audio.is_some() {
                cmd.arg("-c:a").arg("aac").arg("-shortest");
            }
        }
        VideoFormat::Webm => {
            cmd.arg("-c:v")
                .arg("libvpx-vp9")
                .arg("-crf")
                .arg("30")
                .arg("-b:v")
                .arg("0")
                .arg("-pix_fmt")
                .arg("yuv420p");
            if audio.is_some() {
                cmd.arg("-c:a").arg("libopus").arg("-shortest");
            }
        }
        VideoFormat::Gif => {
            cmd.arg("-filter_complex")
                .arg("[0:v] split [a][b];[a] palettegen [p];[b][p] paletteuse");
        }
    }

    cmd.arg(output_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    Ok(cmd.spawn()?)
}

fn extract_first_audio_temp(
    archive: &DcastArchive,
) -> Result<Option<(tempfile::NamedTempFile, u64)>, RenderError> {
    let Some(track) = archive.doc.audio.first() else {
        return Ok(None);
    };
    let Some(bytes) = archive.assets.get(&track.asset) else {
        return Ok(None);
    };
    let mime = archive
        .doc
        .assets
        .get(&track.asset)
        .map(|a| a.mime.as_str())
        .unwrap_or("audio/ogg");
    let suffix = if mime.contains("wav") {
        ".wav"
    } else if mime.contains("mp3") || mime.contains("mpeg") {
        ".mp3"
    } else if mime.contains("webm") {
        ".webm"
    } else if mime.contains("m4a") || mime.contains("mp4") {
        ".m4a"
    } else {
        ".ogg"
    };
    let mut tmp = tempfile::Builder::new().suffix(suffix).tempfile()?;
    std::io::Write::write_all(&mut tmp, bytes)?;
    Ok(Some((tmp, track.start_ms)))
}

async fn wait_for_player_ready(client: &CdpClient, timeout: Duration) -> Result<(), RenderError> {
    let expr = r#"(async () => {
        if (typeof window.__domcastRender === 'function') {
            await document.fonts.ready;
            return true;
        }
        if (window.__domcastPlayer) {
            await document.fonts.ready;
            return true;
        }
        const el = document.querySelector('domcast-player');
        if (el && el.player) {
            await document.fonts.ready;
            return true;
        }
        return false;
    })()"#;

    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if let Ok(val) = client.eval_json(None, expr, true, Duration::from_secs(5)).await
            && val.as_bool() == Some(true)
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    Err(RenderError::PlayerInit(format!(
        "timed out waiting for player ready after {timeout:?}"
    )))
}

fn default_render_html(w: u32, h: u32) -> String {
    format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  html, body {{ margin: 0; padding: 0; width: {w}px; height: {h}px; overflow: hidden; background: #000; }}
  #mount {{ width: {w}px; height: {h}px; }}
</style>
<script src="/player.min.js"></script>
</head>
<body>
<div id="mount"></div>
<script>
(async () => {{
  const mount = document.getElementById('mount');
  const player = await window.domcast.createPlayer(mount, {{
    src: '/recording.dcast',
    fit: 'contain',
    syncAnimations: true,
  }});
  await player.seek(0);
  await document.fonts.ready;
  window.__domcastPlayer = player;
  window.__domcastRender = async (ms) => {{
    await player.seek(ms);
  }};
}})();
</script>
</body>
</html>"#
    )
}
