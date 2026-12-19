use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use url::Url;

#[derive(Debug, Error)]
pub enum ChromeError {
    #[error("Chrome/Chromium binary not found. Set CHROME_PATH or install Google Chrome.")]
    NotFound,
    #[error("failed to launch Chrome at {path}: {source}")]
    Launch {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("timed out waiting for Chrome DevTools endpoint after {0:?}")]
    StartupTimeout(Duration),
    #[error("failed to create temp user data dir: {0}")]
    TempDir(#[from] std::io::Error),
    #[error("failed to connect to CDP endpoint '{endpoint}': {message}")]
    Endpoint { endpoint: String, message: String },
    #[error("HTTP error querying CDP endpoint '{url}': {source}")]
    Http {
        url: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("no attachable page target found at '{0}'")]
    NoPageTarget(String),
    #[error("no page target matches '{target}' (open pages: {available})")]
    TargetNotFound { target: String, available: String },
}

#[derive(Debug, Clone)]
pub struct ChromeLaunchOpts {
    pub headless: bool,
    pub viewport_w: u32,
    pub viewport_h: u32,
    pub initial_url: Option<String>,
    pub extra_args: Vec<String>,
    pub startup_timeout: Duration,
    /// Play the browser's sound into this PulseAudio sink (`PULSE_SINK`), for a host that
    /// captures it. `None`: the browser is muted.
    pub audio_sink: Option<String>,
}

impl Default for ChromeLaunchOpts {
    fn default() -> Self {
        Self {
            headless: true,
            viewport_w: 1280,
            viewport_h: 800,
            initial_url: None,
            extra_args: Vec::new(),
            startup_timeout: Duration::from_secs(20),
            audio_sink: None,
        }
    }
}

/// Owned Chrome/Chromium child process with automatic temp profile cleanup on drop.
pub struct ChromeProcess {
    child: Child,
    /// Write end of the watchdog's pipe: when this process dies (even by SIGKILL) the pipe
    /// closes and the watchdog ends Chrome's process group.
    watchdog: Option<std::process::ChildStdin>,
    user_data_dir: Option<tempfile::TempDir>,
    pub debug_port: u16,
    pub browser_ws_url: String,
}

impl ChromeProcess {
    pub fn http_base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.debug_port)
    }

    pub async fn page_targets(&self) -> Result<Vec<TargetInfo>, ChromeError> {
        fetch_json_list(&self.http_base_url()).await
    }

    pub async fn new_page(&self, url: &str) -> Result<TargetInfo, ChromeError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| ChromeError::Http {
                url: self.http_base_url(),
                source: e,
            })?;
        let encoded = urlencoding_component(url);
        let endpoint = format!("{}/json/new?{encoded}", self.http_base_url());
        let resp = client
            .put(&endpoint)
            .send()
            .await
            .map_err(|e| ChromeError::Http {
                url: endpoint.clone(),
                source: e,
            })?;
        if resp.status().is_success() {
            return resp
                .json::<TargetInfo>()
                .await
                .map_err(|e| ChromeError::Http {
                    url: endpoint,
                    source: e,
                });
        }
        // Fallback to GET for older Chromium builds
        let resp = client
            .get(&endpoint)
            .send()
            .await
            .map_err(|e| ChromeError::Http {
                url: endpoint.clone(),
                source: e,
            })?;
        resp.json::<TargetInfo>()
            .await
            .map_err(|e| ChromeError::Http {
                url: endpoint,
                source: e,
            })
    }

    pub async fn shutdown(mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
        // Closing the pipe also ends any Chrome helper still in the group.
        self.watchdog.take();
        let _ = self.user_data_dir.take();
    }
}

impl Drop for ChromeProcess {
    fn drop(&mut self) {
        kill_group(&self.child);
        let _ = self.child.start_kill();
    }
}

/// Spawns Chrome. On Linux from one launcher thread that lives as long as the process: the
/// parent-death signal fires when the *thread* that forked exits, and runtime threads (the
/// blocking pool's) come and go.
#[cfg(target_os = "linux")]
fn spawn_chrome(cmd: Command) -> std::io::Result<Child> {
    use std::sync::{Mutex, OnceLock, mpsc};
    type Job = (Command, tokio::runtime::Handle, mpsc::Sender<std::io::Result<Child>>);
    static LAUNCHER: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    let launcher = LAUNCHER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("domcast-chrome-launcher".into())
            .spawn(move || {
                for (mut cmd, rt, back) in rx {
                    let _rt = rt.enter();
                    let _ = back.send(cmd.spawn());
                }
            })
            .expect("chrome launcher thread");
        Mutex::new(tx)
    });
    let (back, result) = mpsc::channel();
    launcher
        .lock()
        .unwrap()
        .send((cmd, tokio::runtime::Handle::current(), back))
        .map_err(|_| std::io::Error::other("chrome launcher thread is gone"))?;
    result.recv().map_err(|_| std::io::Error::other("chrome launcher thread is gone"))?
}

#[cfg(not(target_os = "linux"))]
fn spawn_chrome(mut cmd: Command) -> std::io::Result<Child> {
    cmd.spawn()
}

/// Chrome runs in its own process group (see `launch_chrome`): ends it, renderers included.
fn kill_group(child: &Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: plain syscall on a process group we created; no memory is touched.
        unsafe {
            libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    let _ = child;
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetInfo {
    pub id: String,
    #[serde(rename = "type")]
    pub target_type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub web_socket_debugger_url: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionInfo {
    #[serde(default)]
    pub browser: String,
    #[serde(default)]
    pub web_socket_debugger_url: Option<String>,
}

#[derive(Debug, Clone)]
pub enum ResolvedCdp {
    /// Direct page WebSocket URL ready to attach.
    PageWs {
        ws_url: String,
        target_id: Option<String>,
        url: Option<String>,
        http_base: Option<String>,
    },
    /// Browser-level WebSocket URL (attach to a page target via `Target.*`).
    BrowserWs {
        ws_url: String,
        http_base: Option<String>,
    },
}

/// Discovers a local Chrome/Chromium executable.
pub fn find_chrome_binary() -> Result<PathBuf, ChromeError> {
    if let Ok(explicit) = std::env::var("CHROME_PATH") {
        let p = PathBuf::from(explicit.trim());
        if !p.as_os_str().is_empty() && p.is_file() {
            return Ok(p);
        }
    }

    let fixed_candidates = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
    ];
    for c in fixed_candidates {
        let p = Path::new(c);
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
    }

    let path_names = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
    ];
    if let Ok(path_env) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_env) {
            for name in path_names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
    }

    Err(ChromeError::NotFound)
}

/// Launches Chrome/Chromium with an ephemeral debugging port and clean temp profile.
pub async fn launch_chrome(opts: &ChromeLaunchOpts) -> Result<ChromeProcess, ChromeError> {
    let chrome_path = find_chrome_binary()?;
    let user_data_dir = tempfile::Builder::new()
        .prefix("domcast-chrome-")
        .tempdir()?;

    let mut cmd = Command::new(&chrome_path);
    cmd.arg("--remote-debugging-port=0")
        .arg(format!("--user-data-dir={}", user_data_dir.path().display()))
        // The page's content never reaches disk: an off-the-record profile keeps the HTTP cache,
        // history, sessions and storage in memory. The temp profile outlives a SIGKILLed
        // recorder, and must then hold nothing of the page.
        .arg("--incognito")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-background-networking")
        .arg("--disable-background-timer-throttling")
        .arg("--disable-backgrounding-occluded-windows")
        .arg("--disable-client-side-phishing-detection")
        .arg("--disable-component-update")
        .arg("--disable-default-apps")
        .arg("--disable-dev-shm-usage")
        .arg("--disable-extensions")
        // A fresh profile fetches Chrome's own models (~45 MB) seconds after launch, whatever
        // the two switches above say: on a home link they take it all for ten seconds.
        .arg("--disable-features=Translate,MediaRouter,OptimizationGuideModelDownloading,OptimizationHintsFetching,OptimizationTargetPrediction,OptimizationHints")
        .arg("--disable-hang-monitor")
        .arg("--disable-popup-blocking")
        .arg("--disable-prompt-on-repost")
        .arg("--disable-renderer-backgrounding")
        .arg("--disable-sync")
        .arg("--metrics-recording-only")
        .arg("--password-store=basic")
        .arg("--use-mock-keychain")
        .arg(format!("--window-size={},{}", opts.viewport_w, opts.viewport_h));

    match &opts.audio_sink {
        Some(sink) => {
            cmd.env("PULSE_SINK", sink).arg("--autoplay-policy=no-user-gesture-required");
        }
        None => {
            cmd.arg("--mute-audio");
        }
    }

    if opts.headless {
        // WebGL on a host without a GPU (servers, sandboxes, CI): Chrome's software renderer.
        // Chrome no longer falls back to it on its own, and a page's WebGL canvas (maps, 3D
        // scenes, many sites' heroes) would just fail to draw.
        cmd.arg("--enable-unsafe-swiftshader");
        cmd.arg("--headless=new")
            .arg("--hide-scrollbars");
    }

    if std::env::var("CHROME_NO_SANDBOX")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        cmd.arg("--no-sandbox").arg("--disable-setuid-sandbox");
    }
    if let Ok(extra_env) = std::env::var("CHROME_ARGS") {
        for arg in extra_env.split_whitespace() {
            cmd.arg(arg);
        }
    }

    for arg in &opts.extra_args {
        cmd.arg(arg);
    }

    cmd.arg(opts.initial_url.as_deref().unwrap_or("about:blank"));
    // Chrome lives only as long as domcast: its own process group (killed whole on drop), and
    // on Linux the kernel kills it when domcast dies however it dies (signal, panic, SIGKILL).
    #[cfg(unix)]
    cmd.process_group(0);
    // (The death signal follows the thread that forks, so Chrome is spawned from a thread that
    // lives as long as the process: see `spawn_chrome`.)
    #[cfg(target_os = "linux")]
    {
        let parent = std::process::id() as libc::pid_t;
        // SAFETY: async-signal-safe syscalls only, between fork and exec.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // domcast may have died before prctl took effect.
                if libc::getppid() != parent {
                    libc::_exit(0);
                }
                Ok(())
            });
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Its own process group, so the watchdog can end Chrome and all its helpers at once.
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = spawn_chrome(cmd).map_err(|source| ChromeError::Launch {
        path: chrome_path.clone(),
        source,
    })?;
    let watchdog = child.id().and_then(spawn_watchdog);

    let stderr = child.stderr.take().expect("stderr piped");
    let ws_url = wait_for_devtools_ws(stderr, user_data_dir.path(), opts.startup_timeout).await;
    let ws_url = match ws_url {
        Ok(url) => url,
        Err(e) => {
            let _ = child.kill().await;
            return Err(e);
        }
    };

    let parsed = Url::parse(&ws_url).map_err(|e| ChromeError::Endpoint {
        endpoint: ws_url.clone(),
        message: e.to_string(),
    })?;
    let debug_port = parsed.port().ok_or_else(|| ChromeError::Endpoint {
        endpoint: ws_url.clone(),
        message: "missing port in DevTools WebSocket URL".into(),
    })?;

    Ok(ChromeProcess {
        child,
        watchdog,
        user_data_dir: Some(user_data_dir),
        debug_port,
        browser_ws_url: ws_url,
    })
}

async fn wait_for_devtools_ws(
    stderr: tokio::process::ChildStderr,
    user_data_dir: &Path,
    timeout: Duration,
) -> Result<String, ChromeError> {
    let active_port_path = user_data_dir.join("DevToolsActivePort");
    let mut lines = BufReader::new(stderr).lines();

    let wait_fut = async {
        let mut poll = tokio::time::interval(Duration::from_millis(50));
        loop {
            tokio::select! {
                line_res = lines.next_line() => {
                    match line_res {
                        Ok(Some(line)) => {
                            if let Some(idx) = line.find("DevTools listening on ") {
                                let ws = line[idx + "DevTools listening on ".len()..].trim();
                                if ws.starts_with("ws://") || ws.starts_with("wss://") {
                                    // Keep draining stderr in the background so Chrome never blocks on pipe fill.
                                    tokio::spawn(async move {
while let Ok(Some(_)) = lines.next_line().await {}
                                    });
                                    return Ok(ws.to_string());
                                }
                            }
                        }
                        Ok(None) => {
                            // Stderr closed; try DevToolsActivePort once before failing.
                            if let Some(ws) = read_active_port(&active_port_path) {
                                return Ok(ws);
                            }
                            return Err(ChromeError::Endpoint {
                                endpoint: "local chrome".into(),
                                message: "Chrome exited before reporting DevTools endpoint".into(),
                            });
                        }
                        Err(e) => {
                            return Err(ChromeError::Endpoint {
                                endpoint: "local chrome".into(),
                                message: format!("error reading Chrome stderr: {e}"),
                            });
                        }
                    }
                }
                _ = poll.tick() => {
                    if let Some(ws) = read_active_port(&active_port_path) {
                        tokio::spawn(async move {
                            while let Ok(Some(_)) = lines.next_line().await {}
                        });
                        return Ok(ws);
                    }
                }
            }
        }
    };

    tokio::time::timeout(timeout, wait_fut)
        .await
        .map_err(|_| ChromeError::StartupTimeout(timeout))?
}

fn read_active_port(path: &Path) -> Option<String> {
    let content = std::fs::read_to_string(path).ok()?;
    let mut parts = content.lines();
    let port = parts.next()?.trim().parse::<u16>().ok()?;
    let ws_path = parts.next()?.trim();
    if ws_path.is_empty() {
        return None;
    }
    Some(format!("ws://127.0.0.1:{port}{ws_path}"))
}

/// Resolves `--cdp <port|http://...|ws://...>` into a page or browser WebSocket URL, choosing
/// the page `target` (exact target id or URL/title substring; default: the first real page,
/// which `/json/list` reports most-recently-active first).
pub async fn resolve_cdp_endpoint(endpoint: &str, target: Option<&str>) -> Result<ResolvedCdp, ChromeError> {
    let trimmed = endpoint.trim();
    let bad = |message: &str| ChromeError::Endpoint {
        endpoint: endpoint.into(),
        message: message.into(),
    };
    if trimmed.is_empty() {
        return Err(bad("empty CDP endpoint"));
    }
    if trimmed.chars().all(|c| c.is_ascii_digit()) {
        let port: u16 = trimmed.parse().map_err(|_| bad("invalid port number"))?;
        return resolve_from_http(&format!("http://127.0.0.1:{port}"), target).await;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return resolve_from_http(trimmed.trim_end_matches('/'), target).await;
    }
    if trimmed.starts_with("ws://") || trimmed.starts_with("wss://") {
        let http_base = ws_to_http_base(trimmed);
        if trimmed.contains("/devtools/page/") {
            return Ok(ResolvedCdp::PageWs {
                ws_url: trimmed.to_string(),
                target_id: trimmed.rsplit('/').next().map(|s| s.to_string()),
                url: None,
                http_base,
            });
        }
        return Ok(ResolvedCdp::BrowserWs {
            ws_url: trimmed.to_string(),
            http_base,
        });
    }
    if trimmed.contains(':') && !trimmed.contains('/') {
        return resolve_from_http(&format!("http://{trimmed}"), target).await;
    }
    Err(bad("expected a port (9222), http:// host, or ws:// URL"))
}

async fn resolve_from_http(base: &str, target: Option<&str>) -> Result<ResolvedCdp, ChromeError> {
    match fetch_json_list(base).await {
        Ok(targets) => {
            if let Some(page) = pick_page_target(&targets, target)?
                && let Some(ws) = page.web_socket_debugger_url.clone()
            {
                return Ok(ResolvedCdp::PageWs {
                    ws_url: ws,
                    target_id: Some(page.id.clone()),
                    url: Some(page.url.clone()),
                    http_base: Some(base.to_string()),
                });
            }
        }
        // Some CDP proxies only expose /json/version; fall through to the browser socket.
        Err(e) if target.is_some() => return Err(e),
        Err(_) => {}
    }
    let version = fetch_json_version(base).await?;
    let ws_url = version
        .web_socket_debugger_url
        .ok_or_else(|| ChromeError::NoPageTarget(base.to_string()))?;
    Ok(ResolvedCdp::BrowserWs {
        ws_url,
        http_base: Some(base.to_string()),
    })
}

fn is_internal_url(url: &str) -> bool {
    url.starts_with("chrome://")
        || url.starts_with("devtools://")
        || url.starts_with("chrome-extension://")
        || url.starts_with("chrome-untrusted://")
}

/// Picks the page to record. `want` matches an exact target id first, then a URL or title
/// substring (case-insensitive). Without `want`: the first non-internal page, else the first
/// page. `Ok(None)` = no pages at all; an unmatched `want` is an error listing the candidates.
pub fn pick_page_target<'a>(targets: &'a [TargetInfo], want: Option<&str>) -> Result<Option<&'a TargetInfo>, ChromeError> {
    let pages: Vec<&TargetInfo> = targets
        .iter()
        .filter(|t| t.target_type == "page" && t.web_socket_debugger_url.is_some())
        .collect();
    if let Some(want) = want.map(str::trim).filter(|w| !w.is_empty()) {
        if let Some(p) = pages.iter().find(|t| t.id == want) {
            return Ok(Some(*p));
        }
        let needle = want.to_ascii_lowercase();
        if let Some(p) = pages.iter().find(|t| {
            t.url.to_ascii_lowercase().contains(&needle) || t.title.to_ascii_lowercase().contains(&needle)
        }) {
            return Ok(Some(*p));
        }
        let available = pages
            .iter()
            .map(|t| format!("{} {}", t.id, t.url))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(ChromeError::TargetNotFound {
            target: want.to_string(),
            available,
        });
    }
    Ok(pages
        .iter()
        .find(|t| !is_internal_url(&t.url))
        .or_else(|| pages.first())
        .copied())
}

pub async fn fetch_json_version(http_base: &str) -> Result<VersionInfo, ChromeError> {
    let url = format!("{}/json/version", http_base.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| ChromeError::Http {
            url: url.clone(),
            source: e,
        })?;
    let resp = client.get(&url).send().await.map_err(|e| ChromeError::Http {
        url: url.clone(),
        source: e,
    })?;
    resp.json::<VersionInfo>().await.map_err(|e| ChromeError::Http {
        url,
        source: e,
    })
}

pub async fn fetch_json_list(http_base: &str) -> Result<Vec<TargetInfo>, ChromeError> {
    let url = format!("{}/json/list", http_base.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| ChromeError::Http {
            url: url.clone(),
            source: e,
        })?;
    let resp = client.get(&url).send().await.map_err(|e| ChromeError::Http {
        url: url.clone(),
        source: e,
    })?;
    resp.json::<Vec<TargetInfo>>()
        .await
        .map_err(|e| ChromeError::Http { url, source: e })
}

fn ws_to_http_base(ws_url: &str) -> Option<String> {
    let parsed = Url::parse(ws_url).ok()?;
    let scheme = if parsed.scheme() == "wss" {
        "https"
    } else {
        "http"
    };
    let host = parsed.host_str()?;
    match parsed.port() {
        Some(port) => Some(format!("{scheme}://{host}:{port}")),
        None => Some(format!("{scheme}://{host}")),
    }
}

fn urlencoding_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Starts a watchdog that ends Chrome's process group (`pgid`) once this process is gone: it
/// blocks reading a pipe only we write to, which the OS closes when we die, however we die.
/// Not polling; no-op off Unix.
#[cfg(unix)]
fn spawn_watchdog(pgid: u32) -> Option<std::process::ChildStdin> {
    use std::os::unix::process::CommandExt;
    let script = "cat >/dev/null; kill -TERM -\"$0\" 2>/dev/null && { sleep 2; kill -KILL -\"$0\" 2>/dev/null; }; exit 0";
    let mut wd = std::process::Command::new("/bin/sh")
        .args(["-c", script, &pgid.to_string()])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        // Its own group too: a Ctrl-C to our group must not take the watchdog down first.
        .process_group(0)
        .spawn()
        .ok()?;
    let stdin = wd.stdin.take();
    // Reap it whenever it finishes.
    std::thread::spawn(move || {
        let _ = wd.wait();
    });
    stdin
}

#[cfg(not(unix))]
fn spawn_watchdog(_pgid: u32) -> Option<std::process::ChildStdin> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_real_http_page_over_internal() {
        let targets = vec![
            TargetInfo {
                id: "1".into(),
                target_type: "page".into(),
                title: "DevTools".into(),
                url: "devtools://devtools/bundled/inspector.html".into(),
                web_socket_debugger_url: Some("ws://127.0.0.1:9222/devtools/page/1".into()),
            },
            TargetInfo {
                id: "2".into(),
                target_type: "page".into(),
                title: "My App".into(),
                url: "http://localhost:3000/dashboard".into(),
                web_socket_debugger_url: Some("ws://127.0.0.1:9222/devtools/page/2".into()),
            },
            TargetInfo {
                id: "3".into(),
                target_type: "service_worker".into(),
                title: "SW".into(),
                url: "http://localhost:3000/sw.js".into(),
                web_socket_debugger_url: Some("ws://127.0.0.1:9222/devtools/page/3".into()),
            },
        ];
        let picked = pick_page_target(&targets, None).unwrap().unwrap();
        assert_eq!(picked.id, "2");
        assert_eq!(pick_page_target(&targets, Some("2")).unwrap().unwrap().id, "2");
        assert_eq!(pick_page_target(&targets, Some("DASHBOARD")).unwrap().unwrap().id, "2");
        assert!(matches!(
            pick_page_target(&targets, Some("nope")),
            Err(ChromeError::TargetNotFound { .. })
        ));
    }

    #[test]
    fn ws_to_http_base_parses_port() {
        assert_eq!(
            ws_to_http_base("ws://127.0.0.1:9222/devtools/browser/abc"),
            Some("http://127.0.0.1:9222".to_string())
        );
    }
}
