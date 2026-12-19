//! Live streaming is experimental: `live`, `rec --stream` and `play ws://…` refuse to start
//! without `--experimental` or `DOMCAST_EXPERIMENTAL=1`, and work with either.
#![cfg(all(unix, feature = "stream"))]

use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

fn domcast(args: &[&str], env: Option<&str>) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_domcast"));
    c.args(args).env_remove("DOMCAST_EXPERIMENTAL").stdin(Stdio::null());
    if let Some(v) = env {
        c.env("DOMCAST_EXPERIMENTAL", v);
    }
    c
}

/// The three entry points. The page and stream addresses are never reached when refused.
const ENTRIES: [&[&str]; 3] = [
    &["live", "about:blank", "--port", "0"],
    &["rec", "about:blank", "--stream", "127.0.0.1:0", "--duration", "1s"],
    &["play", "ws://127.0.0.1:9/?t=x"],
];

#[test]
fn live_without_the_opt_in_is_refused_with_how_to_enable_it() {
    for args in ENTRIES {
        // Only `1` opts in.
        for env in [None, Some("0"), Some("")] {
            let out = domcast(args, env).output().unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(2), "{args:?} {env:?}: {err}");
            assert_eq!(err.lines().count(), 1, "one line: {err}");
            for part in ["experimental", "--experimental", "DOMCAST_EXPERIMENTAL=1"] {
                assert!(err.contains(part), "{args:?}: no '{part}' in {err}");
            }
            assert!(out.stdout.is_empty(), "{args:?}");
        }
        let out = domcast(&[&["--json"], args].concat(), None).output().unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!((&doc["ok"], &doc["error"]["code"]), (&false.into(), &"EXPERIMENTAL".into()), "{doc}");
    }
}

/// Runs the command until a line on stdout or stderr contains `ready`, then stops it (SIGTERM).
fn runs_until(args: &[&str], env: Option<&str>, ready: &str) {
    let mut child = domcast(args, env).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let (tx, rx) = mpsc::channel();
    let pipes: [Box<dyn Read + Send>; 2] = [Box::new(child.stdout.take().unwrap()), Box::new(child.stderr.take().unwrap())];
    for pipe in pipes {
        let tx = tx.clone();
        std::thread::spawn(move || BufReader::new(pipe).lines().map_while(Result::ok).for_each(|l| drop(tx.send(l))));
    }
    drop(tx);
    let mut log = Vec::new();
    let mut ok = false;
    while let Ok(line) = rx.recv_timeout(Duration::from_secs(45)) {
        ok = line.contains(ready);
        log.push(line);
        if ok {
            break;
        }
    }
    let _ = Command::new("kill").arg(child.id().to_string()).status();
    let _ = child.wait();
    assert!(ok, "{args:?} {env:?} never printed '{ready}': {log:#?}");
}

#[test]
fn live_runs_with_the_flag_or_the_environment_variable() {
    // The viewer page needs no browser of ours.
    runs_until(&["play", "--experimental", ENTRIES[2][1]], None, "live viewer for ws://");
    runs_until(ENTRIES[2], Some("1"), "live viewer for ws://");
    if domcast_cdp::find_chrome_binary().is_err() {
        eprintln!("skipped live and rec --stream: no Chrome");
        return;
    }
    runs_until(&[ENTRIES[0], &["--experimental"]].concat(), None, "open: http://");
    runs_until(ENTRIES[0], Some("1"), "open: http://");
    runs_until(&[ENTRIES[1], &["--experimental"]].concat(), None, "domcast streaming at ws://");
    runs_until(ENTRIES[1], Some("1"), "domcast streaming at ws://");
}

#[test]
fn help_says_live_is_experimental() {
    let out = domcast(&["--help"], None).output().unwrap();
    let help = String::from_utf8_lossy(&out.stdout).into_owned();
    let line = help.lines().find(|l| l.trim_start().starts_with("live ")).expect("live is listed");
    assert!(line.contains("[experimental]"), "{line}");
}
