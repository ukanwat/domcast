//! A page's JS dialog over a live stream, in headless Chrome (skipped when Chrome is missing; set
//! `CHROME_NO_SANDBOX=1` inside sandboxes). The page changes its DOM and opens a `confirm` at once,
//! so a state read is in flight while the dialog blocks the page. Checks:
//! - every viewer gets `DIALOG` while it is open, redacted with the stream's rules (the one
//!   redaction pipeline), and `{dialog: null}` once answered;
//! - the controller's `INPUT {k: "dialog"}` answers it on the page;
//! - the recording has the `dialog` marks (redacted with the same rules at stop) and stops on time.

use domcast_cdp::{CdpRecorder, EphemeralServer, RecordOpts, find_chrome_binary};
use domcast_format::EventPayload;
use domcast_stream::frame::{self, Resume};
use domcast_stream::{LiveStream, StreamOpts};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

const PAGE: &str = r#"<!doctype html><html><body><p id="t">waiting</p><script>
setTimeout(() => {
  document.getElementById("t").textContent = "asking";
  const r = confirm("Delete TOPSECRET?");
  document.getElementById("t").textContent = "answered " + r;
}, 1500);
</script></body></html>"#;

type Seen = Arc<Mutex<Vec<(u8, Value)>>>;

async fn wait(seen: &Seen, max: Duration, f: impl Fn(&[(u8, Value)]) -> bool) -> bool {
    let end = Instant::now() + max;
    while Instant::now() < end {
        if f(&seen.lock().unwrap()) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_js_dialog_reaches_viewers_redacted_and_the_controller_answers_it() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping live dialog e2e: Chrome binary not found");
        return;
    }
    let mut site = HashMap::new();
    site.insert("/".to_string(), ("text/html; charset=utf-8".to_string(), PAGE.as_bytes().to_vec()));
    let site = EphemeralServer::start(site).await.unwrap();

    let mut opts = StreamOpts::new("127.0.0.1:0".parse().unwrap(), "view-tok".into());
    opts.server.control_token = Some("ctl-tok".into());
    let rules: domcast_opt::PatchSpec = serde_json::from_value(json!({ "ops": [{ "op": "redact", "match": "TOPSECRET" }] })).unwrap();
    opts.publish.redact = Some(rules.clone());
    let (live, tap) = LiveStream::new(opts).await.unwrap();
    let addr = live.local_addr();
    let recorder = CdpRecorder::start_with_tap(
        RecordOpts { url: Some(format!("{}/", site.base_url)), viewport_w: 800, viewport_h: 500, ..Default::default() },
        Some(Box::new(tap)),
    )
    .await
    .unwrap();
    let session = recorder.session();
    live.set_control(session.clone());

    // A controller: joins, takes control, records every frame's type and JSON.
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/?t=ctl-tok")).await.unwrap();
    let (mut tx, mut rx) = ws.split();
    tx.send(Message::Binary(frame::encode_json(frame::RESUME, 0, &Resume::default()).into())).await.unwrap();
    tx.send(Message::Binary(frame::encode_json(frame::CONTROL_REQUEST, 0, &json!({})).into())).await.unwrap();
    let seen: Seen = Arc::default();
    let s = seen.clone();
    let reader = tokio::spawn(async move {
        while let Some(Ok(m)) = rx.next().await {
            let Message::Binary(b) = m else { continue };
            let Ok((ty, _, p)) = frame::decode(&b) else { continue };
            let v = if ty == frame::ASSET { Value::Null } else { frame::decode_json::<Value>(p).unwrap_or(Value::Null) };
            s.lock().unwrap().push((ty, v));
        }
    });
    assert!(wait(&seen, Duration::from_secs(10), |f| f.iter().any(|x| x.0 == frame::CONTROL_GRANT)).await, "control granted");

    // The dialog opens while the page is blocked: viewers are told, redacted.
    let open = |f: &[(u8, Value)]| f.iter().any(|x| x.0 == frame::DIALOG && !x.1["dialog"].is_null());
    assert!(wait(&seen, Duration::from_secs(15), open).await, "DIALOG reached the viewer");
    let d = seen.lock().unwrap().iter().find(|x| x.0 == frame::DIALOG).unwrap().1["dialog"].clone();
    assert_eq!(d["type"], "confirm");
    assert!(d["message"].as_str().unwrap().contains("[REDACTED]"), "{d}");

    // The controller answers; the page goes on with the answer, viewers are told it closed.
    let answer = json!({ "s": 1, "in": [{ "k": "dialog", "accept": true }] });
    tx.send(Message::Binary(frame::encode_json(frame::INPUT, 0, &answer).into())).await.unwrap();
    let closed = |f: &[(u8, Value)]| f.iter().filter(|x| x.0 == frame::DIALOG).any(|x| x.1["dialog"].is_null());
    assert!(wait(&seen, Duration::from_secs(10), closed).await, "DIALOG null after the answer");
    let answered = |f: &[(u8, Value)]| serde_json::to_string(f).unwrap().contains("answered true");
    assert!(wait(&seen, Duration::from_secs(10), answered).await, "the page got the controller's answer");

    let started = Instant::now();
    let mut archive = recorder.stop().await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(10), "stop took {:?}", started.elapsed());
    tokio::time::sleep(Duration::from_millis(200)).await;
    reader.abort();

    // The file is redacted at stop with the same rules, as `rec --stream --redact -o` does.
    domcast_opt::patch(&mut archive, &rules, &Default::default()).unwrap();
    let wire = serde_json::to_string(&*seen.lock().unwrap()).unwrap();
    let file = serde_json::to_string(&archive.doc).unwrap();
    assert!(!wire.contains("TOPSECRET"), "the dialog text leaked to a viewer");
    assert!(!file.contains("TOPSECRET"), "the dialog text leaked to the file");
    let marks: Vec<Value> = archive
        .doc
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Mark(m) if m.name == "dialog" => m.data.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(marks.len(), 2, "{marks:?}");
    assert_eq!(marks[0]["type"], "confirm");
    assert_eq!(marks[1]["closed"], true);
}

/// The recorder never answers a dialog, and stopping while one is open (the page answers no
/// DOM or Runtime command) still ends on time with the state read before it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recording_stops_on_time_with_a_dialog_open() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping: Chrome binary not found");
        return;
    }
    let page = r#"<!doctype html><p id="t">before</p><script>setTimeout(() => { t.textContent = "asking"; alert("hold"); }, 800);</script>"#;
    let mut site = HashMap::new();
    site.insert("/".to_string(), ("text/html; charset=utf-8".to_string(), page.as_bytes().to_vec()));
    let site = EphemeralServer::start(site).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts { url: Some(format!("{}/", site.base_url)), viewport_w: 800, viewport_h: 500, ..Default::default() })
        .await
        .unwrap();
    // The alert opens 800 ms after load and stays open.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let started = Instant::now();
    let archive = recorder.stop().await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(10), "stop took {:?}", started.elapsed());
    let marks: Vec<Value> = archive
        .doc
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Mark(m) if m.name == "dialog" => m.data.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(marks.len(), 1, "opened, never answered by the recorder: {marks:?}");
    assert_eq!(marks[0]["type"], "alert");
}
