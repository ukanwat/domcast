use crate::error::CliError;
use domcast_cdp::engine::LostAsset;
use domcast_cdp::{CdpRecorder, RecordOpts, RecordReport};
use domcast_format::{ColorScheme, DcastArchive};
use domcast_opt::{OptimizeOpts, optimize_no_bigger};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, oneshot};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionFile {
    pub id: String,
    pub pid: u32,
    pub control_port: u16,
    pub started_at: String,
    pub url: Option<String>,
    pub cdp_endpoint: Option<String>,
}

pub fn sessions_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("domcast")
        .join("sessions")
}

pub fn session_file_path(id: &str) -> PathBuf {
    sessions_dir().join(format!("{id}.json"))
}

pub fn list_session_ids() -> Vec<String> {
    let dir = sessions_dir();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("json")
            && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
        {
            ids.push(stem.to_string());
        }
    }
    ids.sort();
    ids
}

pub fn generate_session_id() -> String {
    let existing = list_session_ids();
    for n in 1..10000 {
        let candidate = format!("s{n}");
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
    format!("s-{}", chrono::Utc::now().timestamp_millis())
}

pub fn load_session(id: Option<&str>) -> Result<SessionFile, CliError> {
    let resolved_id = match id {
        Some(s) => s.to_string(),
        None => {
            let ids = list_session_ids();
            if ids.is_empty() {
                return Err(CliError::not_found(
                    "SESSION_NOT_FOUND",
                    "No active domcast recording session found",
                    "Start a session first with `domcast start [url] --cdp <port>`.",
                ));
            }
            if ids.len() > 1 {
                return Err(CliError::bad_args(
                    "AMBIGUOUS_SESSION",
                    format!("Multiple active sessions found: {}", ids.join(", ")),
                    "Specify which session with --session <id>.",
                ));
            }
            ids[0].clone()
        }
    };
    let path = session_file_path(&resolved_id);
    let raw = std::fs::read_to_string(&path).map_err(|_| {
        CliError::not_found(
            "SESSION_NOT_FOUND",
            format!("Session '{resolved_id}' not found"),
            format!("Check active sessions in {} or start a new one with `domcast start`.", sessions_dir().display()),
        )
    })?;
    serde_json::from_str(&raw).map_err(|e| {
        CliError::bad_args(
            "CORRUPT_SESSION",
            format!("Failed to parse session file '{}': {e}", path.display()),
            "Remove the stale session file and start a new recording.",
        )
    })
}

/// Spawns the detached `domcast __daemon` subprocess and waits until its control port is ready.
#[allow(clippy::too_many_arguments)]
pub async fn start_detached_session(session_id: &str, opts: &RecordOpts) -> Result<SessionFile, CliError> {
    let sf_path = session_file_path(session_id);
    if sf_path.exists() {
        return Err(CliError::exists(&sf_path.display().to_string()));
    }
    if let Some(parent) = sf_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            CliError::bad_args("IO_ERROR", format!("Failed to create sessions dir: {e}"), "")
        })?;
    }

    let exe = std::env::current_exe().map_err(|e| {
        CliError::bad_args("EXE_ERROR", format!("Failed to locate domcast binary: {e}"), "")
    })?;

    let mut cmd = std::process::Command::new(exe);
    cmd.arg("__daemon")
        .arg("--session")
        .arg(session_id)
        .arg("--viewport")
        .arg(format!("{}x{}", opts.viewport_w, opts.viewport_h))
        .arg("--dpr")
        .arg(opts.dpr.to_string())
        .arg("--color-scheme")
        .arg(match opts.color_scheme {
            ColorScheme::Light => "light",
            ColorScheme::Dark => "dark",
        });
    if let Some(u) = &opts.url {
        cmd.arg("--url").arg(u);
    }
    if let Some(c) = &opts.cdp_endpoint {
        cmd.arg("--cdp").arg(c);
    }
    if let Some(t) = &opts.target {
        cmd.arg("--target").arg(t);
    }
    if !opts.emulate {
        cmd.arg("--no-emulate");
    }
    if opts.trace {
        cmd.arg("--trace");
    }
    if domcast_format::default_encoding() == domcast_format::TimelineEncoding::Json {
        cmd.arg("--json-timeline");
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = cmd.spawn().map_err(|e| {
        CliError::browser(
            "DAEMON_SPAWN_FAILED",
            format!("Failed to spawn recording daemon: {e}"),
            "Ensure the domcast binary is executable and retry.",
        )
    })?;

    // Wait up to 20s for session file to appear and control port to respond.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(CliError::browser(
                "DAEMON_EXITED",
                format!("Recording daemon exited prematurely with status {status}"),
                "Verify the CDP endpoint or URL is reachable and retry.",
            ));
        }
        if sf_path.is_file()
            && let Ok(raw) = std::fs::read_to_string(&sf_path)
            && let Ok(sf) = serde_json::from_str::<SessionFile>(&raw)
            && http_json_request(sf.control_port, "GET", "/status", None)
                .await
                .is_ok()
        {
            return Ok(sf);
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    let _ = child.kill();
    Err(CliError::browser(
        "DAEMON_TIMEOUT",
        "Timed out waiting for recording daemon to become ready",
        "Verify Chrome/CDP connection and retry.",
    ))
}

/// Sends a live marker to a running session daemon.
pub async fn send_mark(
    session: &SessionFile,
    name: &str,
    label: Option<&str>,
    selector: Option<&str>,
    data: Option<Value>,
) -> Result<Value, CliError> {
    let body = json!({
        "name": name,
        "label": label,
        "selector": selector,
        "data": data,
    });
    http_json_request(session.control_port, "POST", "/mark", Some(body)).await
}

/// Stops a running session daemon and writes the finalized `.dcast` file.
pub async fn send_stop(
    session: &SessionFile,
    out_path: &std::path::Path,
    opt: bool,
) -> Result<Value, CliError> {
    let abs_out = if out_path.is_absolute() {
        out_path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(out_path)
    };
    let body = json!({
        "out": abs_out.to_string_lossy(),
        "opt": opt,
    });
    let mut resp = http_json_request(session.control_port, "POST", "/stop", Some(body)).await?;
    let _ = std::fs::remove_file(session_file_path(&session.id));
    let report = serde_json::from_value(resp["report"].take()).map_err(|e| {
        CliError::browser(
            "SESSION_BAD_RESPONSE",
            format!("saved {}, but the session daemon's report is not readable: {e}", out_path.display()),
            "Check the file with `domcast verify`.",
        )
    })?;
    resp.as_object_mut().map(|o| o.remove("report"));
    saved(out_path, &report, resp)
}

/// Whether a recording is what the page showed: its replay ends in the page's final state, no
/// state was read late, missed or unreadable, and no file the page showed is lacking.
pub fn faithful(report: &RecordReport) -> bool {
    let r = &report.reads;
    report.self_check.as_ref().is_some_and(|c| c.ok) && r.late_reads == 0 && r.drift == 0 && r.unreadable_frames == 0 && report.lost.is_empty()
}

/// The result of a saved recording, for `rec` and `stop`: `info` plus what the recorder reports.
/// The file is kept either way; one that is not [`faithful`] is a failure (exit 6), never ok.
pub fn saved(out: &Path, report: &RecordReport, info: Value) -> Result<Value, CliError> {
    let ok = faithful(report);
    let mut result = info;
    result["ok"] = json!(ok);
    result["self_check"] = json!(report.self_check);
    result["capture"] = json!(report.reads);
    result["unresolved_refs"] = json!(report.unresolved.len());
    result["lost_assets"] = json!(report.lost);
    result["frames_loading_at_stop"] = json!(report.frames_loading_at_stop);
    if ok {
        return Ok(result);
    }
    let r = &report.reads;
    Err(CliError::policy(
        "CAPTURE_NOT_FAITHFUL",
        format!(
            "saved {}, but the recording is not faithful to the page (self_check ok={}, late_reads={} over {} ms, drift={}, unreadable_frames={}, lost_assets={}{})",
            out.display(),
            report.self_check.as_ref().is_some_and(|c| c.ok),
            r.late_reads,
            r.lag_bound_ms,
            r.drift,
            r.unreadable_frames,
            report.lost.len(),
            lost_list(&report.lost)
        ),
        if report.lost.is_empty() {
            "The page changed faster than it could be read, or a change was missed; see `capture` and report the URL."
        } else {
            "The page shows files the browser could not give again (`lost_assets`): start the recorder before the page loads (pass the URL to `rec`/`start`), or reload the page while recording."
        },
    )
    .with_result(result))
}

/// `: <url> (<reason>); ...` of the files a recording lacks (the first few).
pub fn lost_list(lost: &[LostAsset]) -> String {
    let mut out: Vec<String> = lost.iter().take(5).map(|l| format!("{} ({})", l.url, l.reason)).collect();
    if lost.len() > 5 {
        out.push(format!("{} more", lost.len() - 5));
    }
    if out.is_empty() { String::new() } else { format!(": {}", out.join("; ")) }
}

/// Maps a recorder start failure to the CLI contract: an unmatched `--target` is "not found"
/// (exit 3), everything else is a browser/CDP failure (exit 5).
pub fn recorder_start_error(e: domcast_cdp::RecorderError) -> CliError {
    match e {
        domcast_cdp::RecorderError::Chrome(domcast_cdp::ChromeError::TargetNotFound { .. }) => CliError::not_found(
            "TARGET_NOT_FOUND",
            e.to_string(),
            "Pass a target id or a URL/title substring of an open tab (see http://127.0.0.1:<port>/json/list).",
        ),
        domcast_cdp::RecorderError::NavigationFailed(_) => navigation_error(e),
        domcast_cdp::RecorderError::KeyframeTimeout { .. } => CliError::browser(
            "KEYFRAME_TIMEOUT",
            e.to_string(),
            "The page never yielded its first state; the message names what the engine waited for. Retry, or report it with that message.",
        ),
        e => CliError::browser(
            "CDP_START_FAILED",
            e.to_string(),
            "Verify Chrome/Chromium is installed (or set CHROME_PATH) or check your --cdp port/URL.",
        ),
    }
}

/// The page did not load (DNS, connection, TLS, HTTP-level failure shown as Chrome's error
/// page): exit 5, nothing is written.
pub fn navigation_error(e: domcast_cdp::RecorderError) -> CliError {
    CliError::browser(
        "NAVIGATION_FAILED",
        e.to_string(),
        "Check the URL (DNS, network, TLS) and retry; pass --allow-error-pages to record the browser's error page on purpose.",
    )
}

/// Entrypoint for the hidden `domcast __daemon` subprocess.
pub async fn run_daemon(session_id: String, opts: RecordOpts) -> Result<(), CliError> {
    // Journaled as it goes, so a killed daemon leaves `domcast repair <id>.dcast.journal`.
    let journal = sessions_dir().join(format!("{session_id}.dcast.journal"));
    let _ = std::fs::create_dir_all(sessions_dir());
    let created_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let generator = format!("domcast/{}", env!("CARGO_PKG_VERSION"));
    let tap = domcast_stream::journal::JournalTap::create(&journal, Default::default(), &created_at, &generator)
        .map_err(|e| CliError::bad_args("IO_ERROR", format!("cannot write the journal '{}': {e}", journal.display()), ""))?;
    let recorder = match CdpRecorder::start_with_tap(opts.clone(), Some(Box::new(tap))).await {
        Ok(r) => r,
        Err(e) => {
            let _ = std::fs::remove_file(&journal);
            return Err(recorder_start_error(e));
        }
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|e| {
        CliError::browser("CONTROL_BIND_FAILED", format!("Failed to bind control socket: {e}"), "")
    })?;
    let control_port = listener
        .local_addr()
        .map_err(|e| CliError::browser("CONTROL_BIND_FAILED", e.to_string(), ""))?
        .port();

    let sf = SessionFile {
        id: session_id.clone(),
        pid: std::process::id(),
        control_port,
        started_at: chrono::Utc::now().to_rfc3339(),
        url: opts.url.clone(),
        cdp_endpoint: opts.cdp_endpoint.clone(),
    };
    let sf_path = session_file_path(&session_id);
    if let Some(parent) = sf_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let sf_json = serde_json::to_string_pretty(&sf)
        .map_err(|e| CliError::bad_args("JSON_ERROR", e.to_string(), ""))?;
    std::fs::write(&sf_path, sf_json).map_err(|e| {
        CliError::bad_args("IO_ERROR", format!("Failed to write session file: {e}"), "")
    })?;

    let rec_slot = Arc::new(Mutex::new(Some(recorder)));
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let shutdown_tx = Arc::new(Mutex::new(Some(shutdown_tx)));

    loop {
        tokio::select! {
            _ = &mut shutdown_rx => break,
            accept_res = listener.accept() => {
                let Ok((stream, _)) = accept_res else {
                    continue;
                };
                let rec_slot = rec_slot.clone();
                let shutdown_tx = shutdown_tx.clone();
                let sf_path = sf_path.clone();
                let journal = journal.clone();
                tokio::spawn(async move {
                    let _ = handle_control_conn(stream, rec_slot, shutdown_tx, sf_path, journal).await;
                });
            }
        }
    }

    let _ = std::fs::remove_file(&sf_path);
    Ok(())
}

async fn handle_control_conn(
    mut stream: TcpStream,
    rec_slot: Arc<Mutex<Option<CdpRecorder>>>,
    shutdown_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    sf_path: PathBuf,
    journal: PathBuf,
) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let mut expected_len: Option<usize> = None;
    let mut header_end: Option<usize> = None;

    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if header_end.is_none()
            && let Some(pos) = find_subslice(&buf, b"\r\n\r\n")
        {
            let hdr_str = String::from_utf8_lossy(&buf[..pos]);
            let mut cl = 0usize;
            for line in hdr_str.lines() {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    cl = v.trim().parse().unwrap_or(0);
                }
            }
            header_end = Some(pos + 4);
            expected_len = Some(pos + 4 + cl);
        }
        if let Some(total) = expected_len
            && buf.len() >= total
        {
            break;
        }
    }

    let hdr_end = header_end.unwrap_or(buf.len());
    let hdr_str = String::from_utf8_lossy(&buf[..hdr_end]);
    let first = hdr_str.lines().next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let path = parts.next().unwrap_or("/");
    let body_bytes = if hdr_end <= buf.len() {
        &buf[hdr_end..]
    } else {
        &[]
    };

    let (status, resp_json) = match (method, path) {
        ("GET", "/status") => (200, json!({ "ok": true, "recording": true })),
        ("POST", "/mark") => {
            let parsed: Value = serde_json::from_slice(body_bytes).unwrap_or(Value::Null);
            let name = parsed.get("name").and_then(|v| v.as_str()).unwrap_or("mark");
            let label = parsed.get("label").and_then(|v| v.as_str());
            let sel = parsed.get("selector").and_then(|v| v.as_str());
            let data = parsed.get("data").cloned().filter(|v| !v.is_null());
            let guard = rec_slot.lock().await;
            match guard.as_ref() {
                Some(rec) => match rec.mark(name, label, sel, data).await {
                    Ok(t_ms) => (200, json!({ "ok": true, "name": name, "t_ms": t_ms })),
                    Err(e) => (500, json!({ "ok": false, "error": e.to_string() })),
                },
                None => (409, json!({ "ok": false, "error": "session already stopped" })),
            }
        }
        ("POST", "/stop") => {
            let parsed: Value = serde_json::from_slice(body_bytes).unwrap_or(Value::Null);
            let out_str = parsed
                .get("out")
                .and_then(|v| v.as_str())
                .unwrap_or("recording.dcast");
            let do_opt = parsed.get("opt").and_then(|v| v.as_bool()).unwrap_or(false);
            let recorder = rec_slot.lock().await.take();
            let result = match recorder {
                Some(rec) => match rec.stop_with_report().await {
                    Ok((mut archive, report)) => {
                        if do_opt
                            && let Ok(lean) = optimize_no_bigger(&archive, None, &OptimizeOpts::default())
                        {
                            archive = lean.archive;
                        }
                        let save_res = finalize_write(&archive, out_str);
                        let _ = std::fs::remove_file(&sf_path);
                        if save_res.is_ok() {
                            let _ = std::fs::remove_file(&journal);
                        }
                        match save_res {
                            Ok(mut info) => {
                                info["report"] = json!(report);
                                (200, info)
                            }
                            Err(e) => (500, json!({ "ok": false, "error": e })),
                        }
                    }
                    Err(e) => (500, json!({ "ok": false, "error": e.to_string() })),
                },
                None => (409, json!({ "ok": false, "error": "session already stopped" })),
            };
            if let Some(tx) = shutdown_tx.lock().await.take() {
                let _ = tx.send(());
            }
            result
        }
        _ => (404, json!({ "ok": false, "error": "not found" })),
    };

    let body = serde_json::to_vec(&resp_json).unwrap_or_default();
    let status_text = match status {
        200 => "OK",
        404 => "Not Found",
        409 => "Conflict",
        _ => "Internal Server Error",
    };
    let header = format!(
        "HTTP/1.1 {status} {status_text}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(&body).await?;
    stream.flush().await?;
    Ok(())
}

fn finalize_write(archive: &DcastArchive, out_str: &str) -> Result<Value, String> {
    let encoded = archive.encode().map_err(|e| e.to_string())?;
    let path = std::path::Path::new(out_str);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, &encoded).map_err(|e| e.to_string())?;
    let summary = domcast_format::inspect_summary(&archive.doc);
    Ok(json!({
        "ok": true,
        "file": out_str,
        "bytes": encoded.len(),
        "duration_ms": summary.duration_ms,
        "pages": summary.pages.len(),
        "clicks": summary.clicks.len(),
        "markers": summary.markers.len(),
        "assets": summary.stats.assets,
    }))
}

async fn http_json_request(
    port: u16,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Result<Value, CliError> {
    let mut stream = tokio::time::timeout(
        Duration::from_secs(5),
        TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .map_err(|_| {
        CliError::browser(
            "SESSION_TIMEOUT",
            format!("Timed out connecting to session daemon on port {port}"),
            "The session may have exited. Start a new one with `domcast start`.",
        )
    })?
    .map_err(|e| {
        CliError::browser(
            "SESSION_UNREACHABLE",
            format!("Failed to connect to session daemon on port {port}: {e}"),
            format!("The session may have exited. Remove stale session files in {}.", sessions_dir().display()),
        )
    })?;

    let payload = body
        .map(|v| serde_json::to_vec(&v).unwrap_or_default())
        .unwrap_or_default();
    let req = if payload.is_empty() {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
    } else {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        )
    };
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| CliError::browser("SESSION_IO", e.to_string(), ""))?;
    if !payload.is_empty() {
        stream
            .write_all(&payload)
            .await
            .map_err(|e| CliError::browser("SESSION_IO", e.to_string(), ""))?;
    }
    stream
        .flush()
        .await
        .map_err(|e| CliError::browser("SESSION_IO", e.to_string(), ""))?;

    let mut resp = Vec::new();
    let timeout = if path == "/stop" {
        Duration::from_secs(60)
    } else {
        Duration::from_secs(10)
    };
    tokio::time::timeout(timeout, stream.read_to_end(&mut resp))
        .await
        .map_err(|_| {
            CliError::browser(
                "SESSION_TIMEOUT",
                format!("Timed out waiting for session daemon response to {path}"),
                "Retry or check Chrome status.",
            )
        })?
        .map_err(|e| CliError::browser("SESSION_IO", e.to_string(), ""))?;

    let body_start = find_subslice(&resp, b"\r\n\r\n")
        .map(|p| p + 4)
        .unwrap_or(0);
    let resp_json: Value = serde_json::from_slice(&resp[body_start..]).map_err(|e| {
        CliError::browser(
            "SESSION_BAD_RESPONSE",
            format!("Invalid JSON response from session daemon: {e}"),
            "Retry the command.",
        )
    })?;
    if resp_json.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        let msg = resp_json
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("session error");
        return Err(CliError::browser("SESSION_ERROR", msg.to_string(), ""));
    }
    Ok(resp_json)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use domcast_cdp::engine::{ReadStats, SelfCheck};

    /// `rec` and `stop` judge by the same rule: each way to be unfaithful fails, and the report
    /// survives the way from the session daemon to `stop`.
    #[test]
    fn every_unfaithful_recording_fails() {
        let good = || RecordReport {
            self_check: Some(SelfCheck { ok: true, ..Default::default() }),
            reads: ReadStats::default(),
            frames_loading_at_stop: 0,
            unresolved: vec!["https://a.test/never-loaded.png".into()],
            lost: Vec::new(),
            tile_cpu_us: 0,
            final_frame: None,
        };
        let judge = |r: &RecordReport| {
            let sent: RecordReport = serde_json::from_str(&serde_json::to_string(r).unwrap()).unwrap();
            saved(Path::new("a.dcast"), &sent, json!({ "ok": true, "bytes": 7 }))
        };
        let ok = judge(&good()).unwrap();
        assert_eq!((&ok["ok"], &ok["bytes"], &ok["unresolved_refs"]), (&json!(true), &json!(7), &json!(1)));

        type Spoil = fn(&mut RecordReport);
        let cases: [(&str, Spoil); 6] = [
            ("self_check ok=false", |r| r.self_check = Some(SelfCheck::default())),
            ("self_check ok=false", |r| r.self_check = None),
            ("late_reads=2", |r| r.reads.late_reads = 2),
            ("drift=1", |r| r.reads.drift = 1),
            ("unreadable_frames=1", |r| r.reads.unreadable_frames = 1),
            ("lost_assets=1: https://a.test/f.woff2 (gone)", |r| r.lost = vec![LostAsset { url: "https://a.test/f.woff2".into(), reason: "gone".into() }]),
        ];
        for (says, spoil) in cases {
            let mut r = good();
            spoil(&mut r);
            let e = judge(&r).unwrap_err();
            assert_eq!((e.exit_code, e.code), (6, "CAPTURE_NOT_FAITHFUL"), "{says}");
            assert!(e.message.contains(says), "{}", e.message);
            assert_eq!(e.result.unwrap()["ok"], false, "{says}");
        }
    }
}
