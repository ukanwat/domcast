//! The `domcast://` custom protocol: the viewer page, the embedded player, and the
//! current recording's bytes, all served from memory or the local file. No server.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use wry::http::{Request, Response, StatusCode, header};

pub const SCHEME: &str = "domcast";

/// Page origin. WebView2 (and Android) only expose custom schemes as
/// `http://<scheme>.localhost`; WKWebView and WebKitGTK use the scheme directly.
#[cfg(windows)]
pub const ORIGIN: &str = "http://domcast.localhost";
#[cfg(not(windows))]
pub const ORIGIN: &str = "domcast://localhost";

/// Strict CSP for the viewer page: scripts only from our own origin, no remote loads
/// of any kind, recording assets only as `blob:`/`data:` URLs made by the player.
/// The replay iframe is `about:blank` + `sandbox="allow-same-origin"`, so it inherits
/// this policy and also gets the player's own `<meta>` CSP (SCHEMA.md §5).
pub const CSP: &str = "default-src 'none'; script-src 'self'; connect-src 'self'; \
style-src 'self' 'unsafe-inline'; img-src 'self' blob: data:; font-src 'self' blob: data:; \
media-src 'self' blob: data:; frame-src 'self' blob:; base-uri 'none'; form-action 'none'; \
object-src 'none'";

const INDEX_HTML: &str = include_str!("ui/index.html");
const VIEWER_JS: &str = include_str!("ui/viewer.js");
const PLAYER_JS: &str = include_str!("../assets/player.min.js");
/// Pixel tiles + synced media; the player loads it next to itself, only for recordings that need it.
const MEDIA_JS: &str = include_str!("../assets/media.min.js");

/// Per-window state shared with the protocol handler.
#[derive(Debug, Default)]
pub struct Current {
    pub path: Option<PathBuf>,
    /// Bumped on every load so each recording gets a fresh URL (no stale caches).
    pub generation: u64,
}

impl Current {
    pub fn src(&self) -> Option<String> {
        self.path
            .as_ref()
            .map(|_| format!("/rec/{}.dcast", self.generation))
    }
}

/// Options the page script reads from `/config.js` at startup.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageConfig {
    pub start_ms: u64,
    pub autoplay: bool,
    pub loop_playback: bool,
    pub copy_mode: bool,
    pub snapshot: bool,
    /// macOS has a native menu with Cmd+O; elsewhere the page handles Ctrl+O.
    pub native_menu: bool,
}

pub fn handle(
    req: &Request<Vec<u8>>,
    current: &Arc<Mutex<Current>>,
    config: &PageConfig,
) -> Response<Cow<'static, [u8]>> {
    let path = req.uri().path();
    match path {
        "/" | "/index.html" => ok("text/html; charset=utf-8", INDEX_HTML.as_bytes().into()),
        "/player.js" => ok(
            "text/javascript; charset=utf-8",
            PLAYER_JS.as_bytes().into(),
        ),
        "/media.min.js" => ok(
            "text/javascript; charset=utf-8",
            MEDIA_JS.as_bytes().into(),
        ),
        "/viewer.js" => ok(
            "text/javascript; charset=utf-8",
            VIEWER_JS.as_bytes().into(),
        ),
        "/config.js" => {
            let src = current.lock().unwrap().src();
            let js = format!(
                "window.__dcastViewer={};window.__dcastViewer.src={};",
                serde_json::to_string(config).unwrap_or_else(|_| "{}".into()),
                serde_json::to_string(&src).unwrap_or_else(|_| "null".into()),
            );
            ok("text/javascript; charset=utf-8", js.into_bytes().into())
        }
        p if p.starts_with("/rec/") => {
            let cur = current.lock().unwrap();
            let wanted = cur.src();
            match (&cur.path, wanted.as_deref() == Some(p)) {
                (Some(file), true) => match std::fs::read(file) {
                    Ok(bytes) => ok("application/x-dcast", bytes.into()),
                    Err(e) => status(StatusCode::NOT_FOUND, e.to_string()),
                },
                _ => status(StatusCode::NOT_FOUND, "no such recording".into()),
            }
        }
        _ => status(StatusCode::NOT_FOUND, "not found".into()),
    }
}

/// Navigation guard: the page may only ever be our origin. Subframe navigations
/// (the replay iframe's `about:blank`, or a link clicked in copy mode) go through the
/// same check on WebKit, so recorded `https://` links can't load remote content.
pub fn allow_navigation(url: &str) -> bool {
    let same_origin = url
        .strip_prefix(ORIGIN)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    same_origin || url.starts_with("about:") || url.starts_with("blob:")
}

fn ok(mime: &str, body: Cow<'static, [u8]>) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_SECURITY_POLICY, CSP)
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .body(body)
        .expect("static response headers are valid")
}

fn status(code: StatusCode, msg: String) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(code)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(msg.into_bytes().into())
        .expect("static response headers are valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(path: &str, cur: &Arc<Mutex<Current>>) -> Response<Cow<'static, [u8]>> {
        let cfg = PageConfig {
            start_ms: 0,
            autoplay: false,
            loop_playback: false,
            copy_mode: false,
            snapshot: false,
            native_menu: false,
        };
        let req = Request::builder()
            .uri(format!("{ORIGIN}{path}"))
            .body(Vec::new())
            .unwrap();
        handle(&req, cur, &cfg)
    }

    #[test]
    fn serves_page_with_csp_and_no_remote_sources() {
        let cur = Arc::new(Mutex::new(Current::default()));
        let r = get("/", &cur);
        assert_eq!(r.status(), StatusCode::OK);
        let csp = r.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        assert!(csp.starts_with("default-src 'none'"));
        assert!(
            !csp.contains("http"),
            "CSP must not allow any remote origin"
        );
        assert!(!csp.contains("unsafe-eval"));
        let html = std::str::from_utf8(r.body()).unwrap();
        assert!(!html.contains("http://") && !html.contains("https://"));
        assert!(
            html.contains(&format!("content=\"{CSP}\"")),
            "index.html <meta> CSP must equal protocol::CSP"
        );
        assert!(get("/player.js", &cur).body().len() > 10_000);
        assert!(get("/media.min.js", &cur).body().len() > 1_000);
    }

    #[test]
    fn serves_only_the_current_recording() {
        let dir = std::env::temp_dir().join(format!("dcast-proto-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.dcast");
        std::fs::write(&file, b"DCAST\x01\x00\x00bytes").unwrap();
        let cur = Arc::new(Mutex::new(Current {
            path: Some(file),
            generation: 3,
        }));
        assert_eq!(get("/rec/3.dcast", &cur).status(), StatusCode::OK);
        assert_eq!(get("/rec/2.dcast", &cur).status(), StatusCode::NOT_FOUND);
        assert_eq!(
            get("/rec/../../etc/passwd", &cur).status(),
            StatusCode::NOT_FOUND
        );
        let cfg = get("/config.js", &cur);
        assert!(
            std::str::from_utf8(cfg.body())
                .unwrap()
                .contains("\"/rec/3.dcast\"")
        );
    }

    #[test]
    fn navigation_guard_blocks_remote() {
        assert!(allow_navigation(&format!("{ORIGIN}/")));
        assert!(allow_navigation("about:blank"));
        assert!(!allow_navigation("https://example.com/"));
        assert!(!allow_navigation("http://localhost:8080/"));
        assert!(!allow_navigation("file:///etc/passwd"));
        assert!(!allow_navigation(&format!("{ORIGIN}.evil.test/")));
    }
}
