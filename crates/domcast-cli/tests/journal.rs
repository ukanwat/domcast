//! M9: a killed recorder loses at most its last moments. `rec` journals the recording as it goes
//! (headless Chrome; skipped without it; `CHROME_NO_SANDBOX=1` inside sandboxes).

use domcast_format::{DcastArchive, EventPayload, reconstruct_at};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const PAGE: &str = r#"<!doctype html><title>tick</title>
<style>body{font:16px sans-serif} #n{color:#036}</style>
<p>count <span id="n">0</span></p>
<script>let i = 0; setInterval(() => { document.getElementById("n").textContent = String(++i) }, 100);</script>"#;

fn domcast() -> Command {
    Command::new(env!("CARGO_BIN_EXE_domcast"))
}

async fn site() -> domcast_cdp::EphemeralServer {
    let mut routes = HashMap::new();
    routes.insert("/".to_string(), ("text/html; charset=utf-8".to_string(), PAGE.as_bytes().to_vec()));
    domcast_cdp::EphemeralServer::start(routes).await.unwrap()
}

/// Starts `domcast rec`; returns once it says it is recording.
#[allow(clippy::zombie_processes)] // the caller waits for the child
fn start_rec(url: &str, out: &Path, log: &Path) -> (Child, Instant) {
    let mut child = domcast()
        .args(["rec", url, "-o", out.to_str().unwrap(), "--duration", "60s"])
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(log).unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let text = std::fs::read_to_string(log).unwrap_or_default();
        if text.contains("domcast: recording") {
            return (child, Instant::now());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("rec never started: {text}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn counter_at(archive: &DcastArchive, t: u64) -> u64 {
    let v = reconstruct_at(&archive.doc, t).unwrap();
    let html = v.to_html(v.root_id, 10_000);
    let at = html.find("<span id=\"n\">").expect("the counter") + "<span id=\"n\">".len();
    html[at..].split('<').next().unwrap().parse().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigkill_mid_session_recovers_from_the_journal() {
    if domcast_cdp::find_chrome_binary().is_err() {
        return;
    }
    let site = site().await;
    let tmp = TempDir::new().unwrap();
    let out = tmp.path().join("k.dcast");
    let journal = tmp.path().join("k.dcast.journal");
    let (mut rec, started) = start_rec(&format!("{}/", site.base_url), &out, &tmp.path().join("rec.log"));
    std::thread::sleep(Duration::from_millis(3000));
    rec.kill().unwrap(); // SIGKILL: nothing gets to finish
    let killed_after = started.elapsed().as_millis() as u64;
    rec.wait().unwrap();
    assert!(!out.exists(), "a killed recorder wrote no file");
    assert!(journal.exists(), "it left its journal");

    // A new recording to the same path refuses to bury the interrupted one.
    let o = domcast().args(["rec", &format!("{}/", site.base_url), "-o", out.to_str().unwrap(), "--duration", "1s", "--json"]).output().unwrap();
    assert_eq!(o.status.code(), Some(4), "{}", String::from_utf8_lossy(&o.stdout));
    assert!(String::from_utf8_lossy(&o.stdout).contains("domcast repair"));

    let o = domcast().args(["repair", journal.to_str().unwrap(), "--json"]).output().unwrap();
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let r: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(r["recovered"]["complete"], false, "{r}");
    let o = domcast().args(["verify", out.to_str().unwrap(), "--json"]).output().unwrap();
    assert!(o.status.success(), "recovered file verifies: {}", String::from_utf8_lossy(&o.stdout));

    let archive = DcastArchive::read_file(&out).unwrap();
    let end = archive.doc.events.last().unwrap().t;
    // Up to roughly the kill point: the timeline began before "recording" was printed, and the
    // last state read before the kill is at most a read (and its write) behind.
    assert!(end + 1000 >= killed_after, "recovered to {end} ms of {killed_after} ms");
    assert!(archive.doc.meta.duration_ms >= end);
    assert!(matches!(archive.doc.events[0].payload, EventPayload::Kf(_)));
    let (first, last) = (counter_at(&archive, 0), counter_at(&archive, end));
    assert!(last >= first + 15, "the page kept changing and the journal kept up: {first} -> {last}");
    // Its stylesheet came through (a text asset in the journal, inline again in memory).
    let json = serde_json::to_string(&archive.doc).unwrap();
    assert!(json.contains("#036"), "the stylesheet text");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_recording_leaves_no_journal() {
    if domcast_cdp::find_chrome_binary().is_err() {
        return;
    }
    let site = site().await;
    let tmp = TempDir::new().unwrap();
    let out = tmp.path().join("done.dcast");
    let o = domcast().args(["rec", &format!("{}/", site.base_url), "-o", out.to_str().unwrap(), "--duration", "1500ms", "--json", "-q"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert!(out.exists());
    assert!(!tmp.path().join("done.dcast.journal").exists());
}
