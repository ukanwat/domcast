//! Privacy end to end, through the CLI (headless Chrome; skipped without it; set
//! `CHROME_NO_SANDBOX=1` inside sandboxes). The pages in `fixtures/seeded/` carry the marker
//! `S3CRETZQ` in every channel; after redaction it must be in nothing domcast writes or sends:
//! files (decoded, every asset inflated), what a live viewer receives (every frame decoded and
//! reassembled), MCP tool results, and whatever a killed recorder leaves on disk.
#![cfg_attr(not(feature = "stream"), allow(dead_code, unused_imports))]

use domcast_format::DcastArchive;
#[cfg(feature = "stream")]
use futures_util::StreamExt;
use serde_json::{Value, json};
#[cfg(feature = "stream")]
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const MARKER: &str = "S3CRETZQ";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/seeded")
}

fn domcast() -> Command {
    Command::new(env!("CARGO_BIN_EXE_domcast"))
}

fn have_chrome() -> bool {
    domcast_cdp::find_chrome_binary().is_ok()
}

async fn site() -> domcast_cdp::EphemeralServer {
    let mut routes = HashMap::new();
    for (path, file, mime) in [
        ("/index.html", "index.html", "text/html; charset=utf-8"),
        ("/type.html", "type.html", "text/html; charset=utf-8"),
        ("/mirror.html", "mirror.html", "text/html; charset=utf-8"),
        ("/ext.css", "ext.css", "text/css"),
        ("/img.svg", "img.svg", "image/svg+xml"),
    ] {
        routes.insert(path.to_string(), (mime.to_string(), std::fs::read(fixtures().join(file)).unwrap()));
    }
    domcast_cdp::EphemeralServer::start(routes).await.unwrap()
}

/// Every place `MARKER` shows in `text`, in every normalised view (percent and entity encoded
/// copies included).
fn hits(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for v in domcast_opt::normalize::views(text) {
        let mut from = 0;
        while let Some(i) = v[from..].find(MARKER) {
            let at = from + i;
            let end = (at + 24).min(v.len());
            out.push(String::from_utf8_lossy(&v.as_bytes()[at..end]).into_owned());
            from = at + MARKER.len();
        }
    }
    out.sort();
    out.dedup();
    out
}

/// A `.dcast` as text: its JSON and every asset, decoded.
fn file_text(path: &Path) -> String {
    let a = DcastArchive::decode(&std::fs::read(path).unwrap()).unwrap();
    let mut s = serde_json::to_string(&a.doc).unwrap();
    for bytes in a.assets.values() {
        s.push('\n');
        s.push_str(&String::from_utf8_lossy(bytes));
    }
    s
}

#[cfg(feature = "stream")]
/// What a viewer received, as text: frames reassembled from their parts, JSON payloads
/// inflated, asset chunks joined and decoded.
fn viewer_text(frames: &[Vec<u8>]) -> String {
    use domcast_stream::frame;
    let mut parts: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    let mut whole: Vec<Vec<u8>> = Vec::new();
    for f in frames {
        let Ok((ty, seq, p)) = frame::decode(f) else { continue };
        if ty == frame::FRAME_PART && p.len() >= 8 {
            let off = u32::from_le_bytes(p[0..4].try_into().unwrap()) as usize;
            let total = u32::from_le_bytes(p[4..8].try_into().unwrap()) as usize;
            let buf = parts.entry(seq).or_insert_with(|| vec![0; total]);
            let end = (off + p.len() - 8).min(buf.len());
            buf[off..end].copy_from_slice(&p[8..8 + end - off]);
        } else {
            whole.push(f.clone());
        }
    }
    whole.extend(parts.into_values());
    // (A font's subsets come under the whole file's hash.)
    let mut assets: HashMap<String, (Option<String>, Vec<u8>)> = HashMap::new();
    let mut out = String::new();
    for f in &whole {
        let Ok((ty, _, p)) = frame::decode(f) else { continue };
        if ty == frame::ASSET {
            let (h, bytes) = frame::decode_asset(p).unwrap();
            let e = assets.entry(format!("{}#{:?}", h.hash, h.sub)).or_insert_with(|| (h.enc.clone(), vec![0; h.total]));
            let end = (h.off + bytes.len()).min(e.1.len());
            e.1[h.off..end].copy_from_slice(&bytes[..end - h.off]);
        } else {
            out.push_str(&String::from_utf8_lossy(&frame::json_text(p).unwrap_or_else(|_| p.to_vec())));
            out.push('\n');
        }
    }
    for (enc, bytes) in assets.into_values() {
        let bytes = if enc.as_deref() == Some("gzip") {
            let mut d = Vec::new();
            flate2::read::GzDecoder::new(&bytes[..]).read_to_end(&mut d).unwrap();
            d
        } else {
            bytes
        };
        out.push_str(&String::from_utf8_lossy(&bytes));
        out.push('\n');
    }
    out
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Starts `domcast rec <args>`; returns once its stderr says it is recording (and streaming,
/// with `--stream`), with the stream URL if any. Blocks: callers run on a multi-thread runtime,
/// so the page server keeps serving.
// The child is returned to the caller, which waits for it (the lint can't see past the return).
#[allow(clippy::zombie_processes)]
fn start_rec(args: &[&str], log: &Path, env: &[(&str, &str)]) -> (Child, Option<String>) {
    let mut cmd = domcast();
    if args.contains(&"--stream") {
        cmd.env("DOMCAST_EXPERIMENTAL", "1");
    }
    cmd.args(["rec"]).args(args).stdout(Stdio::null()).stderr(std::fs::File::create(log).unwrap());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    let streaming = args.contains(&"--stream");
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let text = std::fs::read_to_string(log).unwrap_or_default();
        // Whole lines only: the log may be read while rec is writing one.
        let url = text.split_inclusive('\n').filter_map(|l| l.strip_suffix('\n')).find_map(|l| l.strip_prefix("domcast streaming at ").map(str::to_string));
        if text.contains("domcast: recording") && (!streaming || url.is_some()) {
            return (child, url);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("rec never started: {text}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn interrupt(child: &mut Child) {
    let _ = Command::new("kill").args(["-INT", &child.id().to_string()]).status();
    let _ = child.wait();
}

/// A raw WebSocket handshake; returns the HTTP status line.
fn handshake(port: u16, path: &str, origin: Option<&str>) -> String {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let origin = origin.map(|o| format!("Origin: {o}\r\n")).unwrap_or_default();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{origin}\r\n"
    )
    .unwrap();
    let mut buf = [0u8; 512];
    let n = s.read(&mut buf).unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").to_string()
}

#[cfg(feature = "stream")]
/// B3: a live stream always needs its token, and a browser page may only connect from the
/// stream's own host (or an allowed origin): any website the person has open can't watch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stream_needs_its_token_and_a_page_on_its_own_host() {
    if !have_chrome() {
        return;
    }
    let site = site().await;
    let tmp = TempDir::new().unwrap();
    let port = free_port();
    let (mut rec, url) = start_rec(
        &[&format!("{}/type.html", site.base_url), "--stream", &format!("127.0.0.1:{port}"), "--duration", "30s"],
        &tmp.path().join("rec.log"),
        &[],
    );
    let url = url.unwrap();
    let token = url.split_once("?t=").map(|(_, t)| t.to_string()).unwrap_or_default();
    let (no_token, evil, own, allowed_elsewhere) = (
        handshake(port, "/", None),
        handshake(port, &format!("/?t={token}"), Some("https://evil.example")),
        handshake(port, &format!("/?t={token}"), Some("http://127.0.0.1:4173")),
        handshake(port, &format!("/?t={token}"), None),
    );
    interrupt(&mut rec);
    assert_eq!(token.len(), 32, "a random token is printed in the viewer URL: {url}");
    assert!(no_token.contains(" 401"), "no token: {no_token}");
    assert!(evil.contains(" 403"), "a foreign page with the token: {evil}");
    assert!(own.contains(" 101"), "`play`'s page on the same host: {own}");
    assert!(allowed_elsewhere.contains(" 101"), "a non-browser client: {allowed_elsewhere}");
}

#[cfg(feature = "stream")]
/// B4: `rec --redact --stream`: a viewer never receives the marker (not even the start of a
/// value being typed), and the saved file is the same recording as without `--stream`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_redaction_reaches_no_viewer_and_the_file_ignores_the_stream() {
    if !have_chrome() {
        return;
    }
    let site = site().await;
    let tmp = TempDir::new().unwrap();
    let rules = fixtures().join("rules.json");
    let rules = rules.to_str().unwrap();
    for page in ["type.html", "index.html"] {
        let page_url = format!("{}/{page}", site.base_url);
        let teed = tmp.path().join(format!("teed-{page}.dcast"));
        let plain = tmp.path().join(format!("plain-{page}.dcast"));
        let port = free_port();
        let (mut rec, url) = start_rec(
            &[&page_url, "--trace", "--redact", rules, "--stream", &format!("127.0.0.1:{port}"), "-o", teed.to_str().unwrap(), "--duration", "4s"],
            &tmp.path().join("rec.log"),
            &[],
        );
        let (ws, _) = tokio_tungstenite::connect_async(url.unwrap()).await.unwrap();
        let (_tx, mut rx) = ws.split();
        let mut frames = Vec::new();
        while let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_secs(15), rx.next()).await {
            if let tokio_tungstenite::tungstenite::Message::Binary(b) = m {
                frames.push(b.to_vec());
            }
        }
        assert!(rec.wait().unwrap().success(), "{}", std::fs::read_to_string(tmp.path().join("rec.log")).unwrap());
        let status = domcast()
            .args(["rec", &page_url, "--trace", "--redact", rules, "-o", plain.to_str().unwrap(), "--duration", "4s"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let viewer = viewer_text(&frames);
        assert!(frames.len() > 3 && viewer.contains("[REDACTED]"), "{page}: the viewer got the redacted page ({} frames)", frames.len());
        assert_eq!(hits(&viewer), Vec::<String>::new(), "{page}: viewer");
        assert_eq!(hits(&file_text(&teed)), Vec::<String>::new(), "{page}: file saved while streaming");
        assert_eq!(hits(&file_text(&plain)), Vec::<String>::new(), "{page}: file");
    }
}

#[cfg(feature = "stream")]
/// The saved file's bytes are always post-redaction: a recorder killed mid-session (SIGKILL,
/// nothing gets to clean up) leaves no copy of the page on disk, neither its own nor in the
/// browser's profile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigkill_mid_session_leaves_no_secret_on_disk() {
    if !have_chrome() {
        return;
    }
    let site = site().await;
    let tmp = TempDir::new().unwrap();
    let out = tmp.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let marker = format!("--dc-privacy-kill={}", std::process::id());
    let rules = fixtures().join("rules.json");
    let (mut rec, _) = start_rec(
        &[
            &format!("{}/index.html", site.base_url),
            "--trace",
            "--redact",
            rules.to_str().unwrap(),
            "--stream",
            &format!("127.0.0.1:{}", free_port()),
            "-o",
            out.join("k.dcast").to_str().unwrap(),
            "--duration",
            "60s",
        ],
        &out.join("rec.log"),
        &[("CHROME_ARGS", &marker)],
    );
    // The page has run its script (secrets in values, URL, console, network) by now.
    std::thread::sleep(Duration::from_millis(2500));
    let pattern = marker.trim_start_matches('-').to_string();
    let ps = Command::new("pgrep").args(["-lf", &pattern]).output().unwrap();
    let ps = String::from_utf8_lossy(&ps.stdout).into_owned();
    let profile = ps
        .split_whitespace()
        .find_map(|a| a.strip_prefix("--user-data-dir="))
        .map(PathBuf::from)
        .expect("the recorder's browser and its profile");
    rec.kill().unwrap(); // SIGKILL
    rec.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Command::new("pgrep").args(["-f", &pattern]).output().map(|o| !o.stdout.is_empty()).unwrap_or(false) {
        assert!(Instant::now() < deadline, "the browser outlived the recorder");
        std::thread::sleep(Duration::from_millis(100));
    }
    fn files(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() { files(&p, out) } else { out.push(p) }
        }
    }
    let mut left = Vec::new();
    files(&out, &mut left);
    files(&profile, &mut left);
    assert!(left.len() > 1, "scanned the profile too: {left:?}");
    let leaked: Vec<String> = left
        .iter()
        .filter(|p| std::fs::read(p).is_ok_and(|b| b.windows(MARKER.len()).any(|w| w == MARKER.as_bytes())))
        .map(|p| p.display().to_string())
        .collect();
    let _ = std::fs::remove_dir_all(&profile);
    assert_eq!(leaked, Vec::<String>::new(), "files left by a killed recorder with the page's secrets");
    // What it left is the journal (M9), and the recording recovered from it is redacted too.
    let journal = out.join("k.dcast.journal");
    assert!(journal.exists() && !out.join("k.dcast").exists(), "{left:?}");
    let o = domcast().args(["repair", journal.to_str().unwrap(), "--json"]).output().unwrap();
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert_eq!(hits(&file_text(&out.join("k.dcast"))), Vec::<String>::new(), "the recovered file");
}

/// Every string value of the recording's JSON.
fn all_strings(path: &Path) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(o) => o.values().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(&serde_json::to_value(DcastArchive::decode(&std::fs::read(path).unwrap()).unwrap().doc).unwrap(), &mut out);
    out
}

/// A page that copies what is typed into it (a text node replaced on every key, one updated in
/// place, re-rendered markup, a hint that never shows the whole value, the title, the URL, the
/// console), recorded in Chrome: no start of the address or the name is left by `patch
/// --redact-regex` or `rec --redact`, and `--verify-no-pii` passes on that and only that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_keystroke_is_left_in_a_page_that_mirrors_typing() {
    if !have_chrome() {
        return;
    }
    let site = site().await;
    let tmp = TempDir::new().unwrap();
    let page = format!("{}/mirror.html", site.base_url);
    let p = |n: &str| tmp.path().join(n).to_str().unwrap().to_string();
    let run = |args: &[&str]| {
        let o = domcast().args(args).output().unwrap();
        (o.status.code().unwrap(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    };
    const EMAIL: &str = r"[\w.+-]+@[\w-]+\.[\w.]+";
    std::fs::write(tmp.path().join("rules.json"), json!({ "ops": [{ "op": "redact", "match": format!("re:/{EMAIL}/") }, { "op": "redact", "match": "Jane Doe" }] }).to_string()).unwrap();
    let (raw, red, rec) = (p("raw.dcast"), p("red.dcast"), p("rec.dcast"));
    let (a, b) = (["rec", &page, "--trace", "-o", &raw, "--duration", "4s"], ["rec", &page, "--trace", "--redact", &p("rules.json"), "-o", &rec, "--duration", "4s"]);
    std::thread::scope(|s| {
        let a = s.spawn(|| run(&a));
        for (code, out) in [run(&b), a.join().unwrap()] {
            // (On a busy machine a read may be late: the file is saved, and redacted all the same.)
            assert!(code == 0 || out.contains("late_reads="), "{out}");
        }
    });
    // The recording has what the rules must reach (which keys share a read varies).
    let before = all_strings(Path::new(&raw));
    for (secret, least) in [("jane.doe@example.com", 20), ("mary.major@example.org", 8), ("Jane Doe", 6)] {
        let starts = before.iter().filter(|s| !s.is_empty() && secret.starts_with(s.as_str())).count();
        assert!(starts >= least && before.iter().any(|s| s == secret), "{secret}: {starts} starts recorded: {before:?}");
    }
    let partly = before.iter().filter(|s| s.contains("is not an address yet") || s.contains("draft") || s.contains(" - Sign up")).count();
    assert!(partly > 5, "{before:?}");

    let (code, out) = run(&["patch", &raw, "-o", &red, "--redact-regex", EMAIL, "--redact-regex", "Jane Doe", "--verify-no-pii"]);
    assert_eq!(code, 0, "{out}");
    for file in [&red, &rec] {
        let left = all_strings(Path::new(file));
        for secret in ["jane.doe@example.com", "mary.major@example.org", "Jane Doe"] {
            let starts: Vec<&String> = left.iter().filter(|s| !s.is_empty() && secret.starts_with(s.as_str()) || s.contains(&secret[..4])).collect();
            assert!(starts.is_empty(), "{file}: {starts:?}");
        }
        for kept in ["Free up to four berths", "Preview", "Mail: "] {
            assert!(left.iter().any(|s| s == kept), "{file}: {kept:?} is not a secret: {left:?}");
        }
        let (code, out) = run(&["patch", file, "-o", &p("again.dcast"), "--redact-regex", EMAIL, "--verify-no-pii", "--force", "--json"]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("\"total_matches\": 0"), "a second pass has nothing left to do: {out}");
    }
}

/// M1: `patch --redact-regex` reaches every channel of the seeded recording (keyframe URL, asset
/// provenance, SVG bytes, click locators, ...), `--verify-no-pii` checks all of it, and MCP tool
/// results over the patched file carry none of it.
#[test]
fn patch_reaches_every_channel_and_mcp_shows_none() {
    let tmp = TempDir::new().unwrap();
    let raw = tmp.path().join("raw.dcast");
    std::fs::copy(fixtures().join("raw.dcast"), &raw).unwrap();
    let red = tmp.path().join("red.dcast");
    assert!(hits(&file_text(&raw)).len() > 20, "the fixture is seeded");

    // The check sees what the rewrite has to reach: before redaction it fails.
    let dry = domcast()
        .args(["patch", raw.to_str().unwrap(), "--redact-regex", "S3CRETZQ-[a-z0-9]+", "--dry-run", "--verify-no-pii", "--json"])
        .output()
        .unwrap();
    assert!(!dry.status.success(), "verify sees the residue before the rewrite");

    let mut child = domcast()
        .arg("mcp")
        .env("DOMCAST_MCP_ROOT", tmp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = std::io::BufRead::lines(std::io::BufReader::new(child.stdout.take().unwrap()));
    let mut id = 0;
    let mut call = |name: &str, args: Value| -> Value {
        id += 1;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": args } });
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap()
    };
    let r = call("patch", json!({ "file": "raw.dcast", "out": "red.dcast", "redact_regex": ["S3CRETZQ-[a-z0-9]+"], "verify_no_pii": true }));
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert_eq!(hits(&file_text(&red)), Vec::<String>::new(), "patched file");

    let mut shown = String::new();
    for (name, args) in [
        ("inspect", json!({ "file": "red.dcast" })),
        ("inspect", json!({ "file": "red.dcast", "at": "1s", "depth": 50 })),
        ("inspect", json!({ "file": "red.dcast", "console": true })),
        ("inspect", json!({ "file": "red.dcast", "network": true })),
        ("inspect", json!({ "file": "red.dcast", "to_playwright": true })),
        ("search", json!({ "file": "red.dcast", "query": "REDACTED" })),
        ("export", json!({ "file": "red.dcast", "out": "red.html" })),
    ] {
        let r = call(name, args.clone());
        assert_eq!(r["result"]["isError"], false, "{name} {args}: {r}");
        shown.push_str(&r.to_string());
    }
    shown.push_str(&std::fs::read_to_string(tmp.path().join("red.html")).unwrap());
    assert!(shown.contains("REDACTED"), "the tools did show the recording");
    assert_eq!(hits(&shown), Vec::<String>::new(), "MCP results and the exported page");
    drop(stdin);
    let _ = child.wait();
}
