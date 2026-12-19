//! The recording engine without a browser: scripted CDP results/events in, sink stream out.

use domcast_cdp::engine::{CdpCommand, EventSink, Followup, RecordOpts, RecorderEngine};
use domcast_format::{DcastEvent, DcastMeta, EventPayload};
use serde_json::{Value, json};

#[derive(Default)]
struct Collect {
    events: Vec<DcastEvent>,
    assets: Vec<(String, String, usize)>,
    meta: Option<DcastMeta>,
}

impl EventSink for Collect {
    fn on_event(&mut self, event: DcastEvent) {
        self.events.push(event);
    }
    fn on_asset(&mut self, key: &str, mime: &str, bytes: Vec<u8>) {
        self.assets.push((key.into(), mime.into(), bytes.len()));
    }
    fn on_end(&mut self, meta: DcastMeta) {
        self.meta = Some(meta);
    }
}

/// Answers the engine's commands like a tiny fake browser; returns commands it did not script.
fn answer(engine: &mut RecorderEngine<Collect>, cmds: Vec<CdpCommand>, now: u64) -> Vec<String> {
    let mut queue = cmds;
    let mut unscripted = Vec::new();
    while let Some(cmd) = (!queue.is_empty()).then(|| queue.remove(0)) {
        let result: Option<Value> = match cmd.followup {
            Followup::Document => Some(json!({ "root": {
                "nodeId": 1, "backendNodeId": 1, "nodeType": 9, "nodeName": "#document",
                "documentURL": "https://app.test/", "childNodeCount": 1, "children": [
                {"nodeId": 2, "backendNodeId": 2, "nodeType": 1, "localName": "html", "nodeName": "HTML", "childNodeCount": 2, "children": [
                    {"nodeId": 3, "backendNodeId": 3, "nodeType": 1, "localName": "head", "nodeName": "HEAD", "childNodeCount": 1, "children": [
                        {"nodeId": 4, "backendNodeId": 4, "nodeType": 1, "localName": "title", "nodeName": "TITLE", "childNodeCount": 1, "children": [
                            {"nodeId": 5, "backendNodeId": 5, "nodeType": 3, "nodeValue": "Sans IO"}]}]},
                    {"nodeId": 6, "backendNodeId": 6, "nodeType": 1, "localName": "body", "nodeName": "BODY", "childNodeCount": 0, "children": []}]}]}})),
            Followup::Metrics => Some(json!({ "cssVisualViewport": { "pageX": 0, "pageY": 120 } })),
            Followup::Snapshot => Some(json!({ "documents": [], "strings": [] })),
            Followup::ResponseBody { .. } => Some(json!({ "body": "iVBORw0KGgo=", "base64Encoded": true })),
            _ => {
                unscripted.push(cmd.method.clone());
                None
            }
        };
        let more = match &result {
            Some(r) => engine.handle_response(cmd.followup, Ok(r), now),
            None => engine.handle_response(cmd.followup, Err(()), now),
        };
        queue.extend(more);
    }
    unscripted
}

#[test]
fn engine_streams_kf_mutations_assets_and_meta_into_sink() {
    let mut engine = RecorderEngine::with_sink(RecordOpts::default(), "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    assert!(setup.iter().any(|c| c.method == "DOM.getDocument"));
    answer(&mut engine, setup, 100);
    assert!(engine.has_keyframe());

    // A subtree inserted by the app, plus an image body from the network.
    let cmds = engine.handle_event(
        "DOM.childNodeInserted",
        &json!({ "parentNodeId": 6, "previousNodeId": 0, "node": {
            "nodeId": 7, "backendNodeId": 7, "nodeType": 1, "localName": "p", "nodeName": "P", "childNodeCount": 1,
            "children": [{"nodeId": 8, "backendNodeId": 8, "nodeType": 3, "nodeValue": "hi"}]}}),
        150,
    );
    assert!(cmds.is_empty(), "complete subtree needs no requestChildNodes");
    engine.handle_event(
        "Network.responseReceived",
        &json!({ "requestId": "r1", "type": "Image", "response": { "url": "https://cdn.test/a.png", "mimeType": "image/png" } }),
        160,
    );
    let cmds = engine.handle_event("Network.loadingFinished", &json!({ "requestId": "r1" }), 170);
    assert_eq!(cmds[0].method, "Network.getResponseBody");
    answer(&mut engine, cmds, 170);
    engine.tick(200);
    engine.end(900);

    let sink = engine.sink();
    let first = &sink.events[0];
    assert_eq!(first.t, 0, "timeline starts at the first keyframe");
    let EventPayload::Kf(kf) = &first.payload else { panic!("first event must be kf") };
    assert_eq!(kf.frame.title, "Sans IO");
    assert_eq!(kf.frame.scroll, [0.0, 120.0]);
    assert!(sink.events.windows(2).all(|w| w[0].t <= w[1].t), "non-decreasing t");
    let add = sink
        .events
        .iter()
        .find_map(|e| match &e.payload {
            EventPayload::Mut(m) => m.add.first().cloned(),
            _ => None,
        })
        .expect("mutation streamed");
    assert_eq!((add.p, add.prev), (6, None));
    assert_eq!(sink.events.iter().find(|e| matches!(e.payload, EventPayload::Mut(_))).unwrap().t, 50);
    assert_eq!(sink.assets, vec![("https://cdn.test/a.png".to_string(), "image/png".to_string(), 8)]);
    let meta = sink.meta.as_ref().expect("on_end called");
    assert_eq!(meta.duration_ms, 800);
    assert_eq!(meta.pages.len(), 1);
    assert_eq!(meta.title, "Sans IO");
}
