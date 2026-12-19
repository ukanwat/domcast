//! The session driver without a browser: which reads the event loop and the tick wait on.

use domcast_cdp::engine::{CdpTransport, RecordOpts, RecordingSession, TransportError, TransportEvent};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::Notify;

/// A tiny page whose stylesheet text reads hang until `release` is notified.
struct HangingSheets {
    release: Arc<Notify>,
    sheet_reads: Arc<AtomicUsize>,
}

impl CdpTransport for HangingSheets {
    async fn send(&self, _session: Option<&str>, method: &str, _params: Value) -> Result<Value, TransportError> {
        match method {
            "CSS.getStyleSheetText" => {
                self.release.notified().await;
                self.sheet_reads.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "text": "p { color: red }" }))
            }
            "DOM.getDocument" | "DOM.describeNode" => Ok(json!({ "root": { "nodeId": 1, "backendNodeId": 1, "nodeType": 9, "nodeName": "#document", "documentURL": "https://app.test/", "children": [
                { "nodeId": 2, "backendNodeId": 2, "nodeType": 1, "localName": "html", "nodeName": "HTML", "children": [
                    { "nodeId": 3, "backendNodeId": 3, "nodeType": 1, "localName": "head", "nodeName": "HEAD", "children": [] },
                    { "nodeId": 4, "backendNodeId": 4, "nodeType": 1, "localName": "body", "nodeName": "BODY", "children": [] }] }] } })),
            "Runtime.evaluate" => Ok(json!({ "result": { "value": "complete" } })),
            _ => Ok(json!({})),
        }
    }

    async fn next_event(&self) -> Option<TransportEvent> {
        None
    }
}

/// Sheet text is not tree state: reading it never holds up the event loop or the tick (and
/// with them every state read). It runs from `pump`, ahead of asset bytes.
#[tokio::test]
async fn sheet_reads_never_hold_up_the_event_loop_or_the_tick() {
    let release = Arc::new(Notify::new());
    let sheet_reads = Arc::new(AtomicUsize::new(0));
    let transport = HangingSheets { release: release.clone(), sheet_reads: sheet_reads.clone() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let session = Arc::new(RecordingSession::new(transport, opts, "2026-12-21T00:00:00Z", || 0u64));
    session.setup().await.expect("setup");
    // Liveness guards only: each step returns at once unless it waits on the hanging read.
    let guard = Duration::from_secs(10);

    let added = json!({ "header": { "styleSheetId": "S1", "origin": "regular", "ownerNode": 3, "sourceURL": "", "isConstructed": false, "disabled": false } });
    tokio::time::timeout(guard, session.handle_event(TransportEvent::new("CSS.styleSheetAdded", added)))
        .await
        .expect("the event loop does not wait on a sheet read");
    tokio::time::timeout(guard, session.handle_event(TransportEvent::new("CSS.styleSheetChanged", json!({ "styleSheetId": "S1" }))))
        .await
        .expect("nor on a changed sheet");
    for _ in 0..3 {
        tokio::time::timeout(guard, session.tick()).await.expect("the tick does not wait on a sheet read");
    }
    assert_eq!(sheet_reads.load(Ordering::SeqCst), 0);

    // The pump runs them.
    let pumper = session.clone();
    let pump = tokio::spawn(async move { pumper.pump().await });
    while sheet_reads.load(Ordering::SeqCst) == 0 {
        release.notify_one();
        tokio::task::yield_now().await;
    }
    while !pump.is_finished() {
        release.notify_one();
        tokio::task::yield_now().await;
    }
    assert!(pump.await.unwrap() >= 1, "the pump read the sheet");
}
