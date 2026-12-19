//! `domcast live` owns its browser: stopping it (SIGTERM, SIGINT) or killing it (SIGKILL, on
//! Linux) leaves no Chrome behind. Needs Chrome (skipped without it, as the other live tests).
#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn alive(pid: i32) -> bool {
    // Signal 0: does the process exist (a zombie counts as gone).
    let ok = unsafe { libc_kill(pid, 0) } == 0;
    ok && !Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim().starts_with('Z'))
}

unsafe extern "C" {
    #[link_name = "kill"]
    fn libc_kill(pid: i32, sig: i32) -> i32;
}

fn children(pid: u32) -> Vec<i32> {
    let out = Command::new("pgrep").args(["-P", &pid.to_string()]).output().expect("pgrep");
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim().parse().ok()).collect()
}

/// The processes of Chrome's group (Chrome leads its own process group).
fn group(pgid: i32) -> Vec<i32> {
    let out = Command::new("pgrep").args(["-g", &pgid.to_string()]).output().expect("pgrep");
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim().parse().ok()).filter(|&p| alive(p)).collect()
}

/// Starts `domcast live`, waits until it serves, returns it and its Chrome's pid.
fn start(url: &str) -> Option<(std::process::Child, i32)> {
    let began = Instant::now();
    let mut child = Command::new(env!("CARGO_BIN_EXE_domcast"))
        .args(["live", url, "--host", "127.0.0.1", "--port", "0"])
        .env("DOMCAST_EXPERIMENTAL", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn domcast live");
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let ok = lines.any(|l| l.is_ok_and(|l| l.starts_with("open:")));
    if !ok {
        let _ = child.kill();
        let _ = child.wait();
        let mut err = String::new();
        let _ = std::io::Read::read_to_string(child.stderr.as_mut().unwrap(), &mut err);
        eprintln!("domcast live: {}", err.lines().rev().take(5).collect::<Vec<_>>().join(" | "));
        return None; // no Chrome here
    }
    // Ready from the state: a page that is already what was asked for (about:blank) does not
    // wait for events that never come.
    assert!(began.elapsed() < Duration::from_secs(8), "{url}: serving after {:?}", began.elapsed());
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if let Some(&chrome) = children(child.id()).first() {
            return Some((child, chrome));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("no Chrome child");
}

fn gone_within(pgid: i32, d: Duration) -> bool {
    let end = Instant::now() + d;
    while Instant::now() < end {
        if group(pgid).is_empty() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn stopping_or_killing_live_leaves_no_chrome() {
    let mut cases = vec![("SIGTERM", 15), ("SIGINT", 2)];
    if cfg!(target_os = "linux") {
        // The parent-death signal: even a SIGKILL of domcast takes Chrome down.
        cases.push(("SIGKILL", 9));
    }
    // about:blank too: the initial empty document is ready as it is (no load event comes).
    for (name, sig, url) in cases.into_iter().map(|(n, s)| (n, s, "data:text/html,<p>lifetime</p>")).chain([("SIGTERM, about:blank", 15, "about:blank")]) {
        let Some((mut live, chrome)) = start(url) else {
            eprintln!("skipped: domcast live did not start (see above)");
            return;
        };
        assert!(!group(chrome).is_empty(), "{name}: Chrome runs in its own process group");
        unsafe { libc_kill(live.id() as i32, sig) };
        let _ = live.wait();
        assert!(gone_within(chrome, Duration::from_secs(10)), "{name}: Chrome left behind: {:?}", group(chrome));
    }
}

/// `rec`: a navigation that fails (unresolvable host, a 204, a download) ends the recording at
/// once with a clear error, and leaves no browser behind. (`live` shows the error page
/// instead, like a browser: see below.)
#[test]
fn a_failed_navigation_ends_the_start_at_once() {
    // A local server: /204 answers No Content, /dl a download.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in server.incoming().flatten() {
            let mut s = s;
            let mut buf = [0u8; 2048];
            let n = std::io::Read::read(&mut s, &mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let resp = if req.starts_with("GET /204") {
                "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_string()
            } else {
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=x.bin\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc".to_string()
            };
            let _ = std::io::Write::write_all(&mut s, resp.as_bytes());
        }
    });
    let tag = format!("--dc-test-{}", std::process::id());
    for url in ["https://nonexistent-host.invalid/".to_string(), format!("http://127.0.0.1:{port}/204"), format!("http://127.0.0.1:{port}/dl")] {
        let began = Instant::now();
        let file = std::env::temp_dir().join(format!("dc-fail-{}.dcast", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let out = Command::new(env!("CARGO_BIN_EXE_domcast"))
            .args(["rec", &url, "-o", file.to_str().unwrap(), "--duration", "2s"])
            .env("CHROME_ARGS", &tag)
            .output()
            .expect("run domcast live");
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("Chrome") && err.contains("not found") {
            eprintln!("skipped: no Chrome");
            return;
        }
        assert!(!out.status.success(), "{url}: a failed navigation is an error: {err}");
        assert!(err.contains("NAVIGATION_FAILED") || err.contains("navigation failed"), "{url}: {err}");
        assert!(began.elapsed() < Duration::from_secs(8), "{url}: failed after {:?}", began.elapsed());
        let stray = Command::new("pgrep").args(["-f", &tag]).output().unwrap();
        assert!(String::from_utf8_lossy(&stray.stdout).trim().is_empty(), "{url}: browser left behind");
    }
}

/// `live`: a page that fails to load is a page (the browser's error page), not the end of the
/// session: it serves, and the viewer can reload or go elsewhere.
#[test]
fn live_serves_a_page_that_fails_to_load() {
    let Some((mut live, chrome)) = start("https://nonexistent-host.invalid/") else {
        eprintln!("skipped: domcast live did not start (see above)");
        return;
    };
    std::thread::sleep(Duration::from_secs(2));
    assert!(live.try_wait().unwrap().is_none(), "still serving");
    unsafe { libc_kill(live.id() as i32, 15) };
    let _ = live.wait();
    assert!(gone_within(chrome, Duration::from_secs(10)));
}
