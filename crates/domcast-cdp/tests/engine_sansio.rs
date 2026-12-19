//! The state-based recording engine without a browser: a scripted fake page answers CDP
//! state reads; the sink stream is checked, including the stop-time self-check.

use domcast_cdp::engine::{CdpCommand, EventSink, Followup, RecordOpts, RecorderEngine};
use domcast_format::{DcastEvent, DcastMeta, EventPayload, FrameSnapshot};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Default)]
struct Collect {
    events: Vec<DcastEvent>,
    assets: Vec<(String, String, usize)>,
    meta: Option<DcastMeta>,
    final_state: Option<(u32, FrameSnapshot)>,
    dialogs: Vec<Option<Value>>,
}

impl EventSink for Collect {
    fn on_event(&mut self, event: DcastEvent) {
        self.events.push(event);
    }
    fn on_asset(&mut self, key: &str, mime: &str, bytes: Vec<u8>) {
        self.assets.push((key.into(), mime.into(), bytes.len()));
    }
    fn on_end(&mut self, meta: DcastMeta, final_state: Option<(u32, FrameSnapshot)>) {
        self.meta = Some(meta);
        self.final_state = final_state;
    }
    fn on_dialog(&mut self, dialog: Option<&Value>) {
        self.dialogs.push(dialog.cloned());
    }
}

/// A fake page: `body` children as (backendNodeId, tag, text).
struct Page {
    body: Vec<(u64, &'static str, String)>,
    input_value: String,
}

thread_local! {
    /// Added to every `backendNodeId` the fake page reports (another host's Chrome numbers the
    /// same nodes differently).
    static BACKEND_SHIFT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn shift_backends(v: &mut Value) {
    let by = BACKEND_SHIFT.with(|s| s.get());
    match v {
        Value::Object(o) => {
            for (k, x) in o.iter_mut() {
                match (k.as_str(), &mut *x) {
                    ("backendNodeId", Value::Number(n)) => *x = json!(n.as_u64().unwrap() + by),
                    ("backendNodeId", Value::Array(a)) => a.iter_mut().for_each(|n| *n = json!(n.as_u64().unwrap() + by)),
                    _ => shift_backends(x),
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(shift_backends),
        _ => {}
    }
}

impl Page {
    fn document(&self) -> Value {
        let mut doc = self.document_unshifted();
        shift_backends(&mut doc);
        doc
    }

    fn document_unshifted(&self) -> Value {
        let body: Vec<Value> = self
            .body
            .iter()
            .map(|(id, tag, text)| {
                let mut el = json!({ "nodeId": id, "backendNodeId": id, "nodeType": 1, "localName": tag, "nodeName": tag.to_uppercase(),
                    "children": [{ "nodeId": id + 1000, "backendNodeId": id + 1000, "nodeType": 3, "nodeValue": text }] });
                if *tag == "input" {
                    el["children"] = json!([]);
                    el["attributes"] = json!(["type", "text"]);
                }
                if *tag == "iframe" {
                    el["children"] = json!([]);
                    el["frameId"] = json!(format!("F{id}"));
                }
                el
            })
            .collect();
        json!({ "root": { "nodeId": 1, "backendNodeId": 1, "nodeType": 9, "nodeName": "#document", "documentURL": "https://app.test/", "children": [
            { "nodeId": 2, "backendNodeId": 2, "nodeType": 1, "localName": "html", "nodeName": "HTML", "children": [
                { "nodeId": 3, "backendNodeId": 3, "nodeType": 1, "localName": "head", "nodeName": "HEAD", "children": [
                    { "nodeId": 4, "backendNodeId": 4, "nodeType": 1, "localName": "title", "nodeName": "TITLE", "children": [
                        { "nodeId": 5, "backendNodeId": 5, "nodeType": 3, "nodeValue": "Sans IO" }] }] },
                { "nodeId": 6, "backendNodeId": 6, "nodeType": 1, "localName": "body", "nodeName": "BODY", "children": body }] }] } })
    }

    fn snapshot(&self) -> Value {
        let input = self.body.iter().find(|(_, tag, _)| *tag == "input").map(|(id, _, _)| *id);
        let mut snap = json!({ "strings": [self.input_value], "documents": [{ "nodes": {
            "backendNodeId": input.into_iter().collect::<Vec<_>>(),
            "inputValue": { "index": if input.is_some() { json!([0]) } else { json!([]) }, "value": [0] } }, "layout": {} }] });
        shift_backends(&mut snap);
        snap
    }
}

/// The node with `backendNodeId == id` in a CDP node tree.
fn find_node(v: &Value, id: u64) -> Option<Value> {
    if v.get("backendNodeId").and_then(|b| b.as_u64()) == Some(id) {
        return Some(v.clone());
    }
    v.get("children")?.as_array()?.iter().find_map(|c| find_node(c, id))
}

/// Answers the engine's commands like a tiny browser; returns how many state reads ran.
fn answer(engine: &mut RecorderEngine<Collect>, page: &mut Page, cmds: Vec<CdpCommand>, now: u64) -> usize {
    let mut queue = cmds;
    let mut reads = 0;
    while !queue.is_empty() {
        let cmd = queue.remove(0);
        let result: Option<Value> = match cmd.followup {
            Followup::StructureA => {
                reads += 1;
                Some(page.document())
            }
            Followup::Values => Some(page.snapshot()),
            Followup::Metrics | Followup::SubtreeStructureDone => Some(json!({ "cssVisualViewport": { "pageX": 0, "pageY": 120 } })),
            Followup::Subtree { .. } => {
                reads += 1;
                cmd.params["backendNodeId"].as_u64().and_then(|b| find_node(&page.document()["root"], b)).map(|n| json!({ "node": n }))
            }
            Followup::NodeContent { .. } => cmd.params["backendNodeId"].as_u64().and_then(|b| find_node(&page.document()["root"], b)).map(|mut n| {
                n.as_object_mut().unwrap().remove("children");
                json!({ "node": n })
            }),
            Followup::Take { .. } => Some(json!({ "result": { "objectId": "handle-20" } })),
            Followup::Node { .. } => Some(json!({ "node": { "backendNodeId": 20 + BACKEND_SHIFT.with(|s| s.get()) } })),
            Followup::ValueObject { id } => Some(json!({ "object": { "objectId": format!("node-{id}") } })),
            Followup::ValueRead { .. } => Some(json!({ "result": { "value": { "v": page.input_value, "x": 0, "y": 0 } } })),
            Followup::SubtreeDone | Followup::Scrollbar => Some(json!({ "result": { "value": { "w": 0, "fonts": [] } } })),
            Followup::Painted => Some(json!({ "result": { "value": true } })),
            Followup::FrameTree => Some(json!({ "frameTree": { "frame": { "id": "top" } } })),
            Followup::ResponseBody { .. } => Some(json!({ "body": "iVBORw0KGgo=", "base64Encoded": true })),
            _ => None,
        };
        let more = match &result {
            Some(r) => engine.handle_response(cmd.followup, Ok(r), now),
            None => engine.handle_response(cmd.followup, Err(()), now),
        };
        for (i, c) in more.into_iter().enumerate() {
            queue.insert(i, c);
        }
    }
    reads
}

/// The `.dcast` id the engine gave the page node with `backendNodeId == backend`.
fn fid(engine: &RecorderEngine<Collect>, backend: u64) -> u32 {
    (1..100_000).find(|i| engine.node_backend(*i) == Some((None, backend))).expect("a node the engine saw")
}

/// A short recording of the fake page: keyframe, a text change, an added node, the end.
fn record_fake_page() -> Vec<String> {
    let mut page = Page { body: vec![(10, "p", "hello".into()), (20, "input", String::new())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    page.body[0].2 = "hello world".into();
    page.body.push((30, "section", "new".into()));
    let by = BACKEND_SHIFT.with(|s| s.get());
    engine.handle_event("DOM.characterDataModified", &json!({ "nodeId": 1010 }), 150);
    let inserted = json!({ "parentNodeId": 6, "previousNodeId": 20, "node": { "nodeId": 30, "backendNodeId": 30 + by, "nodeType": 1, "localName": "section", "childNodeCount": 1 } });
    let pushes = engine.handle_event("DOM.childNodeInserted", &inserted, 150);
    answer(&mut engine, &mut page, pushes, 150);
    tick(&mut engine, &mut page, 200);
    let fin = engine.finalize_commands(300);
    answer(&mut engine, &mut page, fin, 300);
    engine.end(300);
    engine.sink().events.iter().map(|e| serde_json::to_string(e).unwrap()).collect()
}

/// The engine owns the id space: ids are handed out in first-seen order, so two Chromes that
/// number the same nodes differently (and past `u32`) give the same file, with small ids.
#[test]
fn node_ids_do_not_depend_on_chromes_backend_ids() {
    let a = record_fake_page();
    BACKEND_SHIFT.with(|s| s.set(5_000_000_000));
    let b = record_fake_page();
    BACKEND_SHIFT.with(|s| s.set(0));
    assert_eq!(a, b);
    let kf = &a[0];
    assert!(kf.starts_with(r##"[0,"kf",{"epoch":0,"frame":"##), "{kf}");
    assert!(kf.contains(r##""tree":[1,"#doc""##), "the document is the first node seen: {kf}");
    assert!(a.iter().any(|e| e.contains("hello world")), "{a:#?}");
}

/// Only structure reads hand out ids, in document order: a CSS event that names its owner before
/// the first read (the order of events and responses differs by host) does not decide its id.
#[test]
fn a_sheet_owner_named_before_the_first_read_gets_its_document_order_id() {
    for sheet_first in [false, true] {
        let mut page = Page { body: vec![(10, "p", "hello".into()), (20, "input", String::new()), (40, "style", "p{}".into())], input_value: String::new() };
        let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
        let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
        let sheet = json!({ "header": { "styleSheetId": "s1", "origin": "regular", "ownerNode": 40, "sourceURL": "" } });
        let setup = engine.setup_commands();
        if sheet_first {
            let c = engine.handle_event("CSS.styleSheetAdded", &sheet, 0);
            answer(&mut engine, &mut page, c, 0);
        }
        answer(&mut engine, &mut page, setup, 0);
        tick(&mut engine, &mut page, 10);
        if !sheet_first {
            let c = engine.handle_event("CSS.styleSheetAdded", &sheet, 20);
            answer(&mut engine, &mut page, c, 20);
        }
        // #document, html, head, title, "Sans IO", body, p, "hello", input, style.
        assert_eq!(fid(&engine, 40), 10, "sheet_first={sheet_first}");
        assert_eq!(fid(&engine, 1), 1);
    }
}

fn tick(engine: &mut RecorderEngine<Collect>, page: &mut Page, now: u64) -> usize {
    let cmds = engine.tick(now);
    answer(engine, page, cmds, now)
}

#[test]
fn state_reads_stream_kf_diffs_and_self_check() {
    let mut page = Page {
        body: vec![(10, "p", "hello".into()), (20, "input", String::new())],
        input_value: String::new(),
    };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    // The interaction reporter's isolated world (value reads run there).
    engine.handle_event(
        "Runtime.executionContextCreated",
        &json!({ "context": { "id": 7, "name": "domcast", "auxData": { "frameId": "" } } }),
        5,
    );
    // The page has painted already (attached as it is): the first state read is the keyframe.
    assert_eq!(tick(&mut engine, &mut page, 10), 1, "first state read");
    assert!(engine.has_keyframe(), "ready page: first state read is the keyframe");

    // App changes: text edit, a new subtree, a typed value. Events say where; the engine
    // re-reads just there.
    let full_before = engine.read_stats().full_reads;
    page.body[0].2 = "hello world".into();
    page.body.push((30, "section", "new".into()));
    page.input_value = "typed".into();
    engine.handle_event("DOM.characterDataModified", &json!({ "nodeId": 1010 }), 150);
    let inserted = json!({ "parentNodeId": 6, "previousNodeId": 20, "node": { "nodeId": 30, "backendNodeId": 30, "nodeType": 1, "localName": "section", "childNodeCount": 1 } });
    let pushes = engine.handle_event("DOM.childNodeInserted", &inserted, 150);
    assert!(pushes.iter().any(|c| c.method == "DOM.requestChildNodes"), "new node's children get pushed");
    let typed = engine.handle_event("Runtime.bindingCalled", &json!({ "name": "__dcIx", "payload": "{\"k\":\"i\",\"s\":1}" }), 160);
    answer(&mut engine, &mut page, typed, 160);
    assert_eq!(tick(&mut engine, &mut page, 200), 1, "one subtree read (body), not a full read");
    assert_eq!(engine.read_stats().subtree_reads, 1);
    assert_eq!(engine.read_stats().full_reads, full_before);

    // A change racing a read is reported by its DOM event and read as a subtree right after.
    page.body[0].2 = "raced".into();
    engine.handle_event("DOM.characterDataModified", &json!({ "nodeId": 1010 }), 300);
    tick(&mut engine, &mut page, 400);
    assert_eq!(engine.read_stats().subtree_reads, 2, "a text change reads just that node");

    // A change with no CDP event at all is still caught by the heartbeat read, and reported
    // as drift (the event-driven path missed it).
    page.body[0].2 = "silent".into();
    assert_eq!(tick(&mut engine, &mut page, 1500), 1, "heartbeat read");
    // No event before the read marked it: drift, decided by order (no window, no clock).
    assert_eq!(engine.read_stats().drift, 1);

    let fin = engine.finalize_commands(1600);
    answer(&mut engine, &mut page, fin, 1600);
    engine.end(1600);

    let (p_text, section, input) = (fid(&engine, 1010), fid(&engine, 30), fid(&engine, 20));
    let sink = engine.sink();
    assert_eq!(sink.events[0].t, 0);
    assert!(matches!(sink.events[0].payload, EventPayload::Kf(_)));
    assert!(sink.events.windows(2).all(|w| w[0].t <= w[1].t), "non-decreasing t");
    let muts: Vec<_> = sink.events.iter().filter_map(|e| match &e.payload { EventPayload::Mut(m) => Some(m.clone()), _ => None }).collect();
    assert!(muts[0].txt.contains(&(p_text, "hello world".to_string())), "{muts:?}");
    assert!(muts[0].add.iter().any(|a| a.n.id() == section));
    assert!(muts.iter().any(|m| m.txt.contains(&(p_text, "raced".to_string()))));
    let first_mut_t = sink.events.iter().find(|e| matches!(e.payload, EventPayload::Mut(_))).unwrap().t;
    assert_eq!(first_mut_t, engine.timeline_ms(200), "stamped at the read's start");
    assert!(muts.iter().any(|m| m.txt.contains(&(p_text, "silent".to_string()))));
    assert!(sink.events.iter().any(|e| matches!(&e.payload, EventPayload::Inp(i) if i.id == input && i.val.as_deref() == Some("typed"))));
    assert!(sink.events.iter().any(|e| matches!(&e.payload, EventPayload::Scr(s) if s.id == 0 && s.y == 120.0)) || {
        let EventPayload::Kf(kf) = &sink.events[0].payload else { unreachable!() };
        kf.frame.scroll == [0.0, 120.0]
    });
    let meta = sink.meta.as_ref().expect("on_end");
    assert_eq!(meta.title, "Sans IO");
    let (_, fin) = sink.final_state.as_ref().expect("final state");
    assert!(serde_json::to_string(&fin.tree).unwrap().contains("silent"));
}

#[test]
fn archive_sink_self_check_replays_to_final_state() {
    let mut page = Page { body: vec![(10, "p", "a".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::new(opts, "2026-12-21T00:00:00Z");
    let run = |engine: &mut RecorderEngine, cmds: Vec<CdpCommand>, page: &mut Page, now: u64| {
        // Re-use the scripted browser through a throwaway Collect-typed shim.
        let mut q = cmds;
        while !q.is_empty() {
            let cmd = q.remove(0);
            let r = match cmd.followup {
                Followup::StructureA => Some(page.document()),
                Followup::Values => Some(page.snapshot()),
                Followup::Painted => Some(json!({ "result": { "value": true } })),
                _ => None,
            };
            let more = match &r {
                Some(r) => engine.handle_response(cmd.followup, Ok(r), now),
                None => engine.handle_response(cmd.followup, Err(()), now),
            };
            for (i, c) in more.into_iter().enumerate() {
                q.insert(i, c);
            }
        }
    };
    let setup = engine.setup_commands();
    run(&mut engine, setup, &mut page, 0);
    for (t, edit) in [(10u64, None), (100, None), (300, Some("b")), (600, Some("c"))] {
        if let Some(text) = edit {
            page.body.push((10 + t, "li", text.into()));
            engine.handle_event("DOM.childNodeInserted", &json!({}), t - 50);
        }
        let cmds = engine.tick(t);
        run(&mut engine, cmds, &mut page, t);
    }
    let fin = engine.finalize_commands(700);
    run(&mut engine, fin, &mut page, 700);
    engine.end(700);
    let pending = engine.sink_mut().take().expect("archive");
    let check = pending.self_check.clone().expect("self-check ran");
    assert!(check.ok && !check.corrected, "{check:?}");
    assert_eq!(check.expected_nodes, check.replayed_nodes);
}

/// A child session whose reads fail (gone or unreachable) never makes the engine spin: the
/// frame is marked unavailable until it attaches again, and the failure is counted.
#[test]
fn failing_child_session_reads_do_not_spin() {
    let mut page = Page { body: vec![(10, "p", "a".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    tick(&mut engine, &mut page, 60);
    assert!(engine.has_keyframe());

    let attached = json!({ "sessionId": "S1", "targetInfo": { "type": "iframe", "targetId": "F1" }, "waitingForDebugger": true });
    let cmds = engine.handle_event("Target.attachedToTarget", &attached, 100);
    let mut child_sends = 0;
    // Every command on the child session fails.
    let mut run = |engine: &mut RecorderEngine<Collect>, cmds: Vec<CdpCommand>, now: u64, sends: &mut usize| {
        let mut q = cmds;
        while !q.is_empty() {
            let cmd = q.remove(0);
            let more = if cmd.session.is_some() {
                *sends += 1;
                engine.handle_response(cmd.followup, Err(()), now)
            } else {
                let mut sub = vec![cmd];
                answer(engine, &mut page, std::mem::take(&mut sub), now);
                Vec::new()
            };
            for (i, c) in more.into_iter().enumerate() {
                q.insert(i, c);
            }
        }
    };
    run(&mut engine, cmds, 100, &mut child_sends);
    // Child DOM events keep arriving (e.g. queued before it went away).
    for now in (150..1650).step_by(50) {
        engine.handle_event_from(Some("S1"), "DOM.childNodeInserted", &json!({}), now);
        let cmds = engine.tick(now);
        run(&mut engine, cmds, now, &mut child_sends);
    }
    eprintln!("child sends in 1.5 s: {child_sends}, stats {:?}", engine.read_stats());
    assert!(child_sends <= 12, "{child_sends} child sends in 1.5 s");
    assert_eq!(engine.read_stats().unreadable_frames, 1);
}

/// M13: a heartbeat re-reads every state class (sheets and top layer too), so a missed event
/// cannot leave them stale.
#[test]
fn heartbeat_rereads_sheets_and_top_layer() {
    let mut page = Page { body: vec![(10, "p", "a".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    tick(&mut engine, &mut page, 60);
    assert!(engine.has_keyframe());
    let added = json!({ "header": { "styleSheetId": "S1", "origin": "regular", "ownerNode": 4, "sourceURL": "", "isConstructed": false, "disabled": false } });
    let cmds = engine.handle_event("CSS.styleSheetAdded", &added, 100);
    answer(&mut engine, &mut page, cmds, 100);

    // Only commands, no events: what does the next heartbeat read?
    let mut methods = Vec::new();
    let mut q = engine.tick(2000);
    while !q.is_empty() {
        let cmd = q.remove(0);
        methods.push(cmd.method.clone());
        let more = match cmd.followup {
            Followup::StructureA => engine.handle_response(cmd.followup, Ok(&page.document()), 2000),
            Followup::Values => engine.handle_response(cmd.followup, Ok(&page.snapshot()), 2000),
            f => engine.handle_response(f, Err(()), 2000),
        };
        for (i, c) in more.into_iter().enumerate() {
            q.insert(i, c);
        }
    }
    // A full read after the first describes the document root: `getDocument` would re-number
    // every node id and orphan events in flight.
    assert!(methods.iter().any(|m| m == "DOM.describeNode"), "{methods:?}");
    assert!(!methods.iter().any(|m| m == "DOM.getDocument"), "{methods:?}");
    assert!(methods.iter().any(|m| m == "CSS.getStyleSheetText"), "sheets re-read: {methods:?}");
    assert!(methods.iter().any(|m| m == "DOM.getTopLayerElements"), "top layer re-read: {methods:?}");
}

/// A move whose two DOM events are read in separate reads (insertion first) is a move in the
/// stream: never an `add` of a live node, never a duplicate or a loss in the replay.
#[test]
fn a_move_read_in_two_batches_is_never_duplicated() {
    use domcast_format::{DcastArchive, verify_mutation_consistency};
    // body > div#a(10) > section(30) > "x"(31), div#b(20); then the section moves into #b.
    let doc = |in_a: bool| {
        let section = json!({ "nodeId": 30, "backendNodeId": 30, "nodeType": 1, "localName": "section", "nodeName": "SECTION", "children": [
            { "nodeId": 31, "backendNodeId": 31, "nodeType": 3, "nodeValue": "x" }] });
        let a = json!({ "nodeId": 10, "backendNodeId": 10, "nodeType": 1, "localName": "div", "nodeName": "DIV", "attributes": ["id", "a"], "children": if in_a { vec![section.clone()] } else { vec![] } });
        let b = json!({ "nodeId": 20, "backendNodeId": 20, "nodeType": 1, "localName": "div", "nodeName": "DIV", "attributes": ["id", "b"], "children": if in_a { vec![] } else { vec![section] } });
        json!({ "root": { "nodeId": 1, "backendNodeId": 1, "nodeType": 9, "nodeName": "#document", "documentURL": "https://app.test/", "children": [
            { "nodeId": 2, "backendNodeId": 2, "nodeType": 1, "localName": "html", "nodeName": "HTML", "children": [
                { "nodeId": 6, "backendNodeId": 6, "nodeType": 1, "localName": "body", "nodeName": "BODY", "children": [a, b] }] }] } })
    };
    let in_a = std::cell::Cell::new(true);
    let run = |engine: &mut RecorderEngine<Collect>, cmds: Vec<CdpCommand>, now: u64| {
        let mut q = cmds;
        while !q.is_empty() {
            let cmd = q.remove(0);
            let d = doc(in_a.get());
            let r = match &cmd.followup {
                Followup::StructureA => Some(d),
                Followup::Values => Some(json!({ "strings": [], "documents": [] })),
                Followup::Metrics | Followup::SubtreeStructureDone => Some(json!({})),
                Followup::Painted => Some(json!({ "result": { "value": true } })),
                Followup::SubtreeDone | Followup::Scrollbar => Some(json!({ "result": { "value": { "w": 0, "fonts": [] } } })),
                Followup::Subtree { .. } => cmd.params["backendNodeId"].as_u64().and_then(|b| find_node(&d["root"], b)).map(|n| json!({ "node": n })),
                _ => None,
            };
            let more = match &r {
                Some(r) => engine.handle_response(cmd.followup, Ok(r), now),
                None => engine.handle_response(cmd.followup, Err(()), now),
            };
            for (i, c) in more.into_iter().enumerate() {
                q.insert(i, c);
            }
        }
    };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    run(&mut engine, setup, 0);
    let c = engine.tick(10);
    run(&mut engine, c, 10);
    let c = engine.tick(60);
    run(&mut engine, c, 60);
    assert!(engine.has_keyframe());

    in_a.set(false);
    // Only the insertion is known when the next read starts.
    let ins = json!({ "parentNodeId": 20, "previousNodeId": 0, "node": { "nodeId": 30, "backendNodeId": 30, "nodeType": 1, "localName": "section", "childNodeCount": 1 } });
    engine.handle_event("DOM.childNodeInserted", &ins, 100);
    let c = engine.tick(150);
    run(&mut engine, c, 150);
    engine.handle_event("DOM.childNodeRemoved", &json!({ "parentNodeId": 10, "nodeId": 30 }), 160);
    let c = engine.tick(200);
    run(&mut engine, c, 200);
    let fin = engine.finalize_commands(300);
    run(&mut engine, fin, 300);
    engine.end(300);

    let sink = engine.sink();
    let doc_ = domcast_format::DcastDocument {
        v: 1,
        meta: sink.meta.clone().unwrap(),
        assets: Default::default(),
        audio: Vec::new(),
        events: sink.events.clone(),
        annotations: Vec::new(),
        extra: Default::default(),
    };
    let violations = verify_mutation_consistency(&doc_);
    let muts: Vec<String> = sink.events.iter().filter(|e| matches!(e.payload, EventPayload::Mut(_))).map(|e| serde_json::to_string(e).unwrap()).collect();
    assert!(violations.is_empty(), "{violations:?}\n{muts:#?}");
    for t in [150, 200, 300] {
        let vd = domcast_format::reconstruct_at(&doc_, engine.timeline_ms(t)).unwrap();
        let html = vd.to_html(vd.root_id, 32);
        assert_eq!(html.matches("<section").count(), 1, "@{t}: {html}");
        assert!(html.contains(r#"<div id="b"><section>"#), "@{t}: {html}");
    }
    let _ = DcastArchive::new;
}

/// Drift is decided by wire order: a change whose DOM event precedes the heartbeat read's
/// response is explained (not drift); the same change with no event before the response is.
#[test]
fn drift_is_decided_by_event_order_not_time() {
    for event_before_response in [true, false] {
        let mut page = Page { body: vec![(10, "p", "a".into())], input_value: String::new() };
        let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
        let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
        let setup = engine.setup_commands();
        answer(&mut engine, &mut page, setup, 0);
        tick(&mut engine, &mut page, 10);
        tick(&mut engine, &mut page, 60);
        assert!(engine.has_keyframe());

        // The page adds a paragraph; the heartbeat read starts with nothing pending.
        page.body.push((40, "p", "added".into()));
        let mut q = engine.tick(2000);
        while !q.is_empty() {
            let cmd = q.remove(0);
            if matches!(cmd.followup, Followup::StructureA | Followup::Subtree { .. }) && event_before_response {
                // On the wire the insertion event precedes this response: it is handled first.
                let ins = json!({ "parentNodeId": 6, "previousNodeId": 10, "node": { "nodeId": 40, "backendNodeId": 40, "nodeType": 1, "localName": "p", "childNodeCount": 1 } });
                engine.handle_event("DOM.childNodeInserted", &ins, 2000);
            }
            let r = match cmd.followup {
                Followup::StructureA => Some(page.document()),
                Followup::Subtree { .. } => cmd.params["backendNodeId"].as_u64().and_then(|b| find_node(&page.document()["root"], b)).map(|n| json!({ "node": n })),
                Followup::Values => Some(page.snapshot()),
                Followup::Metrics | Followup::SubtreeStructureDone => Some(json!({})),
                Followup::SubtreeDone => Some(json!({ "result": { "value": { "w": 0, "fonts": [] } } })),
                _ => None,
            };
            let more = match &r {
                Some(r) => engine.handle_response(cmd.followup, Ok(r), 2000),
                None => engine.handle_response(cmd.followup, Err(()), 2000),
            };
            for (i, c) in more.into_iter().enumerate() {
                q.insert(i, c);
            }
        }
        let drift = engine.read_stats().drift;
        assert_eq!(drift, if event_before_response { 0 } else { 1 }, "event before response: {event_before_response}");
    }
}


/// A stylesheet that changes while every read of it is in flight (an animation editing its
/// rules, e.g. a fundraising banner) must not keep a state read from completing. Re-reads of
/// a changed sheet are scheduled by the next tick, never chained in front of the read.
#[test]
fn a_continuously_changing_sheet_never_starves_the_state_read() {
    let mut page = Page { body: vec![(10, "p", "a".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    tick(&mut engine, &mut page, 60);
    assert!(engine.has_keyframe());
    let added = json!({ "header": { "styleSheetId": "S1", "origin": "regular", "ownerNode": 4, "sourceURL": "", "isConstructed": false, "disabled": false } });
    let cmds = engine.handle_event("CSS.styleSheetAdded", &added, 100);
    answer(&mut engine, &mut page, cmds, 100);

    // Each tick: answer every command; whenever the sheet is being read, it changes again.
    let run_tick = |engine: &mut RecorderEngine<Collect>, now: u64| -> (usize, usize) {
        let mut q = engine.tick(now);
        let (mut sent, mut reads) = (0, 0);
        while !q.is_empty() {
            sent += 1;
            assert!(sent < 500, "a tick's work must be bounded");
            let cmd = q.remove(0);
            let sheet_read = cmd.method == "CSS.getStyleSheetText" || matches!(cmd.followup, Followup::SheetObject { .. } | Followup::SheetRules { .. });
            if sheet_read {
                let more = engine.handle_event("CSS.styleSheetChanged", &json!({ "styleSheetId": "S1" }), now);
                q.extend(more);
            }
            let more = match cmd.followup {
                Followup::StructureA => {
                    reads += 1;
                    engine.handle_response(cmd.followup, Ok(&page.document()), now)
                }
                // A heartbeat chunk (bounded subtree read).
                Followup::Subtree { .. } => {
                    reads += 1;
                    let node = cmd.params["backendNodeId"].as_u64().and_then(|b| find_node(&page.document()["root"], b)).map(|n| json!({ "node": n })).unwrap_or(json!({}));
                    engine.handle_response(cmd.followup, Ok(&node), now)
                }
                Followup::SubtreeStructureDone => engine.handle_response(cmd.followup, Ok(&json!({})), now),
                Followup::SubtreeDone => engine.handle_response(cmd.followup, Ok(&json!({ "result": { "value": { "w": 0, "fonts": [] } } })), now),
                Followup::Values => engine.handle_response(cmd.followup, Ok(&page.snapshot()), now),
                Followup::SheetSource { .. } => engine.handle_response(cmd.followup, Ok(&json!({ "text": format!("p{{color:#{:06x}}}", now) })), now),
                f => engine.handle_response(f, Err(()), now),
            };
            for (i, c) in more.into_iter().enumerate() {
                q.insert(i, c);
            }
        }
        (sent, reads)
    };
    // The heartbeat: a bounded chunk read plus a re-read of every sheet. It completes.
    let (sent, reads) = run_tick(&mut engine, 2000);
    assert_eq!(reads, 1, "the heartbeat read ran ({sent} commands)");
    assert!(!engine.read_in_flight(), "and completed");
    // Later ticks keep reading the sheet once each, and state reads keep completing.
    let before = engine.read_stats().reads;
    for t in 0..20u64 {
        engine.handle_event("DOM.characterDataModified", &json!({ "nodeId": 1010 }), 2010 + t * 10);
        run_tick(&mut engine, 2010 + t * 10);
        assert!(!engine.read_in_flight(), "tick {t}: read completed");
    }
    assert!(engine.read_stats().reads >= before + 20, "{:?}", engine.read_stats());
}

/// The heartbeat never reads a whole large page at once: an idle tick verifies one unit of at
/// most 2000 nodes, so a subtree read waits behind at most one such chunk, by construction.
#[test]
fn the_heartbeat_reads_bounded_chunks_on_large_pages() {
    let body: Vec<(u64, &'static str, String)> = (0..3000).map(|i| (10 + i * 2, "p", format!("row {i}"))).collect();
    let mut page = Page { body, input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    tick(&mut engine, &mut page, 60);
    assert!(engine.has_keyframe());
    let cmds = engine.tick(2000);
    let structure: Vec<&CdpCommand> = cmds.iter().filter(|c| c.method == "DOM.describeNode" || c.method == "DOM.getDocument").collect();
    assert_eq!(structure.len(), 1, "one chunk per tick: {:?}", cmds.iter().map(|c| &c.method).collect::<Vec<_>>());
    let root = structure[0].params["backendNodeId"].as_u64().expect("a subtree read, not getDocument");
    assert!(![1, 2, 6].contains(&root), "a unit below the 6000-node body, not the document/html/body: {root}");
}

/// A read pause is a lease: pauses are counted, and one never released (its holder went
/// away mid-pause) expires, so reads cannot stay paused for good.
#[test]
fn a_read_pause_that_is_never_released_expires() {
    let mut page = Page { body: vec![(10, "p", "a".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    tick(&mut engine, &mut page, 60);
    assert!(engine.has_keyframe());
    let changed = |engine: &mut RecorderEngine<Collect>, now: u64| {
        engine.handle_event("DOM.characterDataModified", &json!({ "nodeId": 1010 }), now);
    };
    let reads_at = |engine: &mut RecorderEngine<Collect>, page: &mut Page, now: u64| {
        let before = engine.read_stats().reads;
        tick(engine, page, now);
        engine.read_stats().reads - before
    };
    // Two holders pause; one resumes: still paused (the heartbeat too).
    engine.set_reads_paused(true, 100);
    engine.set_reads_paused(true, 110);
    engine.set_reads_paused(false, 120);
    changed(&mut engine, 130);
    assert_eq!(reads_at(&mut engine, &mut page, 140), 0, "still paused by the other holder");
    // The other holder never resumes (it went away): the lease (1 s) runs out.
    assert_eq!(reads_at(&mut engine, &mut page, 900), 0, "within the lease");
    assert!(reads_at(&mut engine, &mut page, 1150) >= 1, "lease expired: reads run again");
    // A new pause after an expired one works normally.
    engine.set_reads_paused(true, 1300);
    changed(&mut engine, 1310);
    assert_eq!(reads_at(&mut engine, &mut page, 1320), 0, "paused again");
    engine.set_reads_paused(false, 1330);
    assert_eq!(reads_at(&mut engine, &mut page, 1340), 1, "resumed");
}

/// A sheet whose source cannot be read and whose CSSOM is hidden (a cross-origin sheet
/// without its text) ends its read: source and CSSOM are each tried once, never in a loop.
#[test]
fn an_unreadable_sheet_does_not_loop() {
    let mut page = Page { body: vec![(10, "p", "a".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    tick(&mut engine, &mut page, 60);
    let added = json!({ "header": { "styleSheetId": "X1", "origin": "regular", "ownerNode": 4, "sourceURL": "https://cdn.other.test/a.css", "isConstructed": false, "disabled": false } });
    let mut q = engine.handle_event("CSS.styleSheetAdded", &added, 100);
    let mut sent = 0;
    while !q.is_empty() {
        sent += 1;
        assert!(sent < 50, "the sheet read loops: {:?}", q.iter().map(|c| c.method.clone()).collect::<Vec<_>>());
        let cmd = q.remove(0);
        let more = match cmd.followup {
            // No source text; the CSSOM node resolves, but its rules are hidden.
            Followup::SheetSource { .. } => engine.handle_response(cmd.followup, Err(()), 100),
            Followup::SheetObject { .. } => engine.handle_response(cmd.followup, Ok(&json!({ "object": { "objectId": "sheet-1" } })), 100),
            Followup::SheetRules { .. } => engine.handle_response(cmd.followup, Ok(&json!({ "result": { "value": { "x": true } } })), 100),
            f => engine.handle_response(f, Err(()), 100),
        };
        for (i, c) in more.into_iter().enumerate() {
            q.insert(i, c);
        }
    }
    // The next tick's state read starts and completes normally.
    page.body.push((40, "p", "b".into()));
    engine.handle_event("DOM.childNodeInserted", &json!({ "parentNodeId": 6, "previousNodeId": 10, "node": { "nodeId": 40, "backendNodeId": 40, "nodeType": 1, "localName": "p", "childNodeCount": 1 } }), 150);
    let before = engine.read_stats().reads;
    tick(&mut engine, &mut page, 200);
    assert!(engine.read_stats().reads > before, "reads go on");
}

/// A cross-site navigation swaps renderer processes, whose backend node ids start over: the
/// new document can have the same root id as the old one. It is still a new document (a new
/// epoch, a nav event, a keyframe), not a diff.
#[test]
fn a_new_document_with_the_same_root_id_is_a_new_document() {
    let mut page = Page { body: vec![(10, "p", "first site".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    tick(&mut engine, &mut page, 60);
    assert_eq!(engine.read_stats().keyframes, 1);
    // The main frame commits a navigation; the new document's ids repeat the old ones.
    engine.handle_event("Page.frameNavigated", &json!({ "frame": { "id": "main", "url": "https://other.test/", "loaderId": "L2" } }), 100);
    page.body = vec![(10, "p", "second site".into())];
    engine.handle_event("Page.lifecycleEvent", &json!({ "frameId": "main", "loaderId": "L2", "name": "firstContentfulPaint" }), 120);
    for t in [130u64, 200, 300] {
        tick(&mut engine, &mut page, t);
    }
    assert_eq!(engine.read_stats().keyframes, 2, "a keyframe for the new document");
    let sink = engine.sink();
    assert!(sink.events.iter().any(|e| matches!(e.payload, EventPayload::Nav(_))), "a nav event");
    let epochs: Vec<u32> = sink.events.iter().filter_map(|e| match &e.payload { EventPayload::Kf(k) => Some(k.epoch), _ => None }).collect();
    assert_eq!(epochs.len(), 2);
    assert_ne!(epochs[0], epochs[1], "a new epoch");
}

/// A new document's first keyframe is taken when the remote browser first paints it, not at
/// its load event (images, fonts and late sheets of a large page take seconds more; they
/// follow as assets). A paint event of the previous document's loader does not count.
#[test]
fn a_new_document_is_shown_at_its_first_paint_not_at_load() {
    let mut page = Page { body: vec![(10, "p", "first".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    assert!(setup.iter().any(|c| c.method == "Page.setLifecycleEventsEnabled" && c.params["enabled"] == true), "lifecycle events on");
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    assert_eq!(engine.read_stats().keyframes, 1);
    engine.handle_event("Page.frameNavigated", &json!({ "frame": { "id": "main", "url": "https://other.test/", "loaderId": "L2" } }), 100);
    page.body = vec![(10, "p", "second".into())];
    // The old document's late paint, another frame's paint, a DOMContentLoaded: not this one's.
    engine.handle_event("Page.lifecycleEvent", &json!({ "frameId": "main", "loaderId": "L1", "name": "firstPaint" }), 110);
    engine.handle_event("Page.lifecycleEvent", &json!({ "frameId": "child", "loaderId": "L2", "name": "firstPaint" }), 115);
    engine.handle_event("Page.lifecycleEvent", &json!({ "frameId": "main", "loaderId": "L2", "name": "DOMContentLoaded" }), 118);
    for t in [120u64, 200, 400, 1000, 15_000] {
        tick(&mut engine, &mut page, t);
    }
    assert_eq!(engine.read_stats().keyframes, 1, "not shown before its paint (and no timer shows it)");
    engine.handle_event("Page.lifecycleEvent", &json!({ "frameId": "main", "loaderId": "L2", "name": "firstPaint" }), 15_010);
    tick(&mut engine, &mut page, 15_020);
    assert_eq!(engine.read_stats().keyframes, 2, "shown at the next tick after the paint, with no load event");
}

/// Back and Forward restore a document from the back/forward cache: no paint event comes for
/// it, it is the painted document it was. It shows at once.
#[test]
fn a_document_restored_from_the_back_forward_cache_shows_at_once() {
    let mut page = Page { body: vec![(10, "p", "first".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    tick(&mut engine, &mut page, 60);
    assert_eq!(engine.read_stats().keyframes, 1);
    engine.handle_event("Page.frameNavigated", &json!({ "frame": { "id": "main", "url": "https://other.test/", "loaderId": "L2" }, "type": "BackForwardCacheRestore" }), 100);
    page.body = vec![(10, "p", "restored".into())];
    for t in [130u64, 200, 300] {
        tick(&mut engine, &mut page, t);
    }
    assert_eq!(engine.read_stats().keyframes, 2, "the restored document shows within 200 ms, with no paint event");
}

/// A JS dialog is browser UI, not DOM, and blocks the page: while it is open no state read
/// starts (state, not a timer), and it is recorded as `dialog` marks (open, then closed with the
/// answer), so replays and agents see it.
#[test]
fn a_js_dialog_holds_reads_and_is_recorded() {
    let mut page = Page { body: vec![(10, "p", "a".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    tick(&mut engine, &mut page, 60);
    assert!(engine.has_keyframe());
    let open = json!({ "url": "https://a.test/", "message": "Sure?", "type": "confirm", "hasBrowserHandler": false, "defaultPrompt": "" });
    engine.set_dialog(Some(&open), None, 100);
    assert_eq!(engine.dialog().unwrap()["message"], "Sure?");
    page.body[0].2 = "b".into();
    engine.handle_event("DOM.characterDataModified", &json!({ "nodeId": 1010 }), 110);
    let before = engine.read_stats().started;
    for t in [120u64, 400, 2000, 20_000] {
        assert!(engine.tick(t).iter().all(|c| !c.method.starts_with("DOM.") && !c.method.starts_with("Runtime.")), "no page read while the dialog is open");
    }
    assert_eq!(engine.read_stats().started, before);
    engine.set_dialog(None, Some(&json!({ "result": false, "userInput": "" })), 20_100);
    assert!(engine.dialog().is_none());
    tick(&mut engine, &mut page, 20_200);
    assert!(engine.read_stats().started > before, "reads resume when it closes");
    let marks: Vec<_> = engine.sink().events.iter().filter_map(|e| match &e.payload { EventPayload::Mark(m) if m.name == "dialog" => m.data.clone(), _ => None }).collect();
    assert_eq!(marks, [json!({ "type": "confirm", "message": "Sure?", "default": "" }), json!({ "closed": true, "accept": false, "text": "" })]);
    // Live consumers are told at once, beside the timeline (where a read in flight would hold
    // the marks while the dialog blocks the page).
    assert_eq!(engine.sink().dialogs, [Some(json!({ "type": "confirm", "message": "Sure?", "default": "" })), None]);
}

/// A readiness signal (the first paint, the first sheets read) only asks for the read that shows
/// the document. One that arrives while that read is in flight is moot once it shows the
/// first keyframe: the changes that follow are read as subtrees, never behind a second full
/// read (on a large page that full read held a child frame's change past the lag bound).
#[test]
fn a_readiness_signal_during_the_first_read_does_not_force_another_full_read() {
    let mut page = Page { body: vec![(10, "p", "a".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    // The page has not painted yet: the first read cannot show it.
    for cmd in engine.setup_commands() {
        if cmd.followup == Followup::Painted {
            engine.handle_response(cmd.followup, Ok(&json!({ "result": { "value": false } })), 0);
        } else {
            answer(&mut engine, &mut page, vec![cmd], 0);
        }
    }
    tick(&mut engine, &mut page, 10);
    assert!(!engine.has_keyframe(), "not painted yet");
    // The first paint asks for the read that shows the page; a second readiness signal lands
    // while that read is in flight.
    engine.handle_event("Page.lifecycleEvent", &json!({ "frameId": "top", "loaderId": "L1", "name": "firstPaint" }), 50);
    let mut q = engine.tick(60);
    let mut in_flight = Vec::new();
    while let Some(cmd) = q.pop() {
        if cmd.followup == Followup::StructureA {
            engine.handle_event("Page.lifecycleEvent", &json!({ "frameId": "top", "loaderId": "L1", "name": "firstContentfulPaint" }), 70);
        }
        in_flight.insert(0, cmd);
    }
    answer(&mut engine, &mut page, in_flight, 80);
    assert!(engine.has_keyframe());
    let full = engine.read_stats().full_reads;

    page.body[0].2 = "b".into();
    engine.handle_event("DOM.characterDataModified", &json!({ "nodeId": 1010 }), 100);
    tick(&mut engine, &mut page, 110);
    let stats = engine.read_stats();
    assert_eq!(stats.full_reads, full, "no second full read: {stats:?}");
    assert_eq!(stats.mutations, 1, "the change is read (as a subtree): {stats:?}");
}

/// A child frame's navigation changes only what its owner element shows: it is read as that
/// subtree, never as a full read of the page (on a large page that full read held the
/// changes behind it past the lag bound).
#[test]
fn a_child_frame_navigation_reads_its_owner_not_the_page() {
    let mut page = Page { body: vec![(10, "p", "a".into()), (20, "iframe", String::new())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    assert!(engine.has_keyframe());
    let full = engine.read_stats().full_reads;
    let subtree = engine.read_stats().subtree_reads;

    engine.handle_event("Page.frameNavigated", &json!({ "frame": { "id": "F20", "parentId": "main", "url": "https://app.test/frame" } }), 100);
    let cmds = engine.tick(110);
    let reads: Vec<(String, Option<u64>)> = cmds
        .iter()
        .filter(|c| c.method == "DOM.describeNode" || c.method == "DOM.getDocument")
        .map(|c| (c.method.clone(), c.params["backendNodeId"].as_u64()))
        .collect();
    assert_eq!(reads, vec![("DOM.describeNode".to_string(), Some(20))], "the owner's subtree only");
    answer(&mut engine, &mut page, cmds, 110);
    let stats = engine.read_stats();
    assert_eq!(stats.full_reads, full, "no full read: {stats:?}");
    assert_eq!(stats.subtree_reads, subtree + 1, "{stats:?}");
}

/// Answers like `answer`, except that the page has not painted and the window is scrolled to
/// `scroll_y` once it is `Some`.
fn answer_never_ready(engine: &mut RecorderEngine<Collect>, page: &mut Page, cmds: Vec<CdpCommand>, now: u64, scroll_y: Option<f64>) {
    for cmd in cmds {
        match cmd.followup {
            Followup::Metrics | Followup::SubtreeStructureDone if scroll_y.is_some() => {
                let more = engine.handle_response(cmd.followup, Ok(&json!({ "cssVisualViewport": { "pageX": 0, "pageY": scroll_y } })), now);
                answer_never_ready(engine, page, more, now, scroll_y);
            }
            Followup::Painted => {
                engine.handle_response(cmd.followup, Ok(&json!({ "result": { "value": false } })), now);
            }
            _ => {
                answer(engine, page, vec![cmd], now);
            }
        }
    }
}

/// A page that never paints (an empty or failed document) is shown when it stops loading, and
/// from then on its mutations, scrolls and console output are recorded: nothing waits for a
/// signal that never comes.
#[test]
fn a_page_that_never_paints_is_shown_when_it_stops_loading_and_recorded() {
    let mut page = Page { body: vec![(10, "p", "a".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, trace: true, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer_never_ready(&mut engine, &mut page, setup, 0, None);
    let mut now = 0;
    for _ in 0..20 {
        now += 100;
        let cmds = engine.tick(now);
        answer_never_ready(&mut engine, &mut page, cmds, now, None);
    }
    assert!(!engine.has_keyframe(), "nothing is shown before the paint or the end of loading");
    engine.handle_event("Page.frameStoppedLoading", &json!({ "frameId": "top" }), now + 1);
    for _ in 0..3 {
        now += 100;
        let cmds = engine.tick(now);
        answer_never_ready(&mut engine, &mut page, cmds, now, None);
    }
    assert!(engine.has_keyframe(), "shown once it stopped loading: {:?}", engine.read_stats());

    // After the first keyframe: a mutation, a console message and a window scroll.
    page.body[0].2 = "b".into();
    engine.handle_event("DOM.characterDataModified", &json!({ "nodeId": 1010 }), now + 10);
    engine.handle_event("Runtime.consoleAPICalled", &json!({ "type": "log", "args": [{ "type": "string", "value": "hello" }] }), now + 20);
    let cmds = engine.handle_event("Runtime.bindingCalled", &json!({ "name": "__dcIx", "payload": "{\"k\":\"s\",\"s\":0}" }), now + 30);
    answer_never_ready(&mut engine, &mut page, cmds, now + 30, Some(500.0));
    for t in 1..=10 {
        let cmds = engine.tick(now + 30 + t * 50);
        answer_never_ready(&mut engine, &mut page, cmds, now + 30 + t * 50, Some(500.0));
    }
    let stats = engine.read_stats().clone();
    assert!(stats.subtree_reads > 0, "changes are read as subtrees once shown: {stats:?}");
    let end = now + 1000;
    let fin = engine.finalize_commands(end);
    answer_never_ready(&mut engine, &mut page, fin, end, Some(500.0));
    engine.end(end);

    let p_text = fid(&engine, 1010);
    let sink = engine.sink();
    let has = |f: &dyn Fn(&EventPayload) -> bool| sink.events.iter().any(|e| f(&e.payload));
    assert!(has(&|p| matches!(p, EventPayload::Mut(m) if m.txt.contains(&(p_text, "b".to_string())))), "the mutation");
    assert!(has(&|p| matches!(p, EventPayload::Log(l) if l.text == "hello")), "the console message");
    assert!(has(&|p| matches!(p, EventPayload::Scr(s) if s.id == 0 && s.y == 500.0)), "the scroll");
}

/// Events held behind a read are emitted even if the recording ends before that read answers
/// (the browser went away, the host stopped): held events are never dropped.
#[test]
fn events_held_behind_an_unanswered_read_are_emitted_at_the_end() {
    let mut page = Page { body: vec![(10, "p", "a".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, trace: true, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    assert!(engine.has_keyframe());

    // A full read starts (events were lost: resync) and is never answered; a console message
    // arrives meanwhile.
    engine.handle_event("Domcast.resync", &json!({}), 100);
    let unanswered = engine.tick(110);
    assert!(engine.read_in_flight(), "{:?}", unanswered.iter().map(|c| &c.method).collect::<Vec<_>>());
    engine.handle_event("Runtime.consoleAPICalled", &json!({ "type": "log", "args": [{ "type": "string", "value": "held" }] }), 120);
    // The final read is never answered either.
    let _ = engine.finalize_commands(200);
    engine.end(200);

    let sink = engine.sink();
    assert!(sink.events.iter().any(|e| matches!(&e.payload, EventPayload::Log(l) if l.text == "held")), "the held log is emitted");
    assert!(sink.meta.is_some());
}

/// Shown page, trace on, the interaction reporter's world ready.
fn shown_engine(page: &mut Page) -> RecorderEngine<Collect> {
    let opts = RecordOpts { url: None, canvas_fps: 0, trace: true, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, page, setup, 0);
    engine.handle_event("Runtime.executionContextCreated", &json!({ "context": { "id": 7, "name": "domcast", "auxData": { "frameId": "" } } }), 5);
    tick(&mut engine, page, 10);
    tick(&mut engine, page, 100);
    assert!(engine.has_keyframe());
    engine
}

fn logged(engine: &RecorderEngine<Collect>, text: &str) -> Option<u64> {
    engine.sink().events.iter().find(|e| matches!(&e.payload, EventPayload::Log(l) if l.text == text)).map(|e| e.t)
}

/// A reported scroll holds events only until the next read, of any kind: one whose element
/// never resolves (gone, unreadable) must not hold the recording back. (The first scroll
/// stamping held every later event until a read covered the scroll: shadcn's recordings
/// stopped at 3-4 s.)
#[test]
fn a_reported_scroll_never_holds_events_past_the_next_read() {
    let mut page = Page { body: vec![(10, "p", "a".into())], input_value: String::new() };
    let mut engine = shown_engine(&mut page);
    // An element scroll whose node is never resolved (its commands are never answered).
    let _unanswered = engine.handle_event("Runtime.bindingCalled", &json!({ "name": "__dcIx", "payload": "{\"k\":\"s\",\"s\":3}" }), 200);
    engine.handle_event("Runtime.consoleAPICalled", &json!({ "type": "log", "args": [{ "type": "string", "value": "after" }] }), 210);
    for t in 1..=4 {
        tick(&mut engine, &mut page, 210 + t * 100);
    }
    assert!(logged(&engine, "after").is_some(), "held behind a scroll no read covers: {:?}", engine.read_stats());
    // A DOM change then reads as a subtree, and everything after it is emitted too.
    page.body[0].2 = "b".into();
    engine.handle_event("DOM.characterDataModified", &json!({ "nodeId": 1010 }), 700);
    engine.handle_event("Runtime.consoleAPICalled", &json!({ "type": "log", "args": [{ "type": "string", "value": "later" }] }), 710);
    tick(&mut engine, &mut page, 800);
    tick(&mut engine, &mut page, 900);
    assert!(logged(&engine, "later").is_some());
}

/// Answers like `answer`, with the window scrolled to `y`.
fn answer_scrolled(engine: &mut RecorderEngine<Collect>, page: &mut Page, cmds: Vec<CdpCommand>, now: u64, y: f64) {
    for cmd in cmds {
        match cmd.followup {
            Followup::Metrics | Followup::SubtreeStructureDone => {
                let more = engine.handle_response(cmd.followup, Ok(&json!({ "cssVisualViewport": { "pageX": 0, "pageY": y } })), now);
                answer_scrolled(engine, page, more, now, y);
            }
            _ => {
                answer(engine, page, vec![cmd], now);
            }
        }
    }
}

/// A window scroll's offsets are stamped when the page reported the scroll, not when they were
/// read (later), so they come before what happened after the scroll.
#[test]
fn a_window_scroll_is_stamped_at_its_report() {
    let mut page = Page { body: vec![(10, "p", "a".into())], input_value: String::new() };
    let mut engine = shown_engine(&mut page);
    let cmds = engine.handle_event("Runtime.bindingCalled", &json!({ "name": "__dcIx", "payload": "{\"k\":\"s\",\"s\":0}" }), 200);
    answer_scrolled(&mut engine, &mut page, cmds, 200, 500.0);
    engine.handle_event("Runtime.consoleAPICalled", &json!({ "type": "log", "args": [{ "type": "string", "value": "after scroll" }] }), 240);
    for t in [260, 360] {
        let cmds = engine.tick(t);
        answer_scrolled(&mut engine, &mut page, cmds, t, 500.0);
    }
    let scr = engine.sink().events.iter().find(|e| matches!(&e.payload, EventPayload::Scr(s) if s.id == 0 && s.y == 500.0)).map(|e| e.t).expect("window scroll recorded");
    let log = logged(&engine, "after scroll").expect("log emitted");
    // Reported at 200, logged at 240, read at 260: stamped at its report, 40 ms before the log.
    assert_eq!(log - scr, 40, "scroll at {scr}, log at {log}");
}

/// The per-tick cap on dirty sheet re-reads defers, never drops: ten changed sheets are all
/// read again over the next ticks.
#[test]
fn the_sheet_reread_cap_defers_and_never_drops() {
    let mut page = Page { body: vec![(10, "p", "a".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    tick(&mut engine, &mut page, 60);
    let ids: Vec<String> = (0..10).map(|i| format!("S{i}")).collect();
    let text_for = |sid: &str, v: u32| format!(".{sid}{{color:#{v:06x}}}");
    // Answers sheet reads with the sheet's current text; records which sheets were read.
    let run = |engine: &mut RecorderEngine<Collect>, cmds: Vec<CdpCommand>, v: u32, now: u64| -> Vec<String> {
        let mut q = cmds;
        let mut read = Vec::new();
        while !q.is_empty() {
            let cmd = q.remove(0);
            let more = match &cmd.followup {
                Followup::SheetSource { sheet } => {
                    read.push(sheet.clone());
                    engine.handle_response(cmd.followup.clone(), Ok(&json!({ "text": text_for(sheet, v) })), now)
                }
                _ => engine.handle_response(cmd.followup, Err(()), now),
            };
            for (i, c) in more.into_iter().enumerate() {
                q.insert(i, c);
            }
        }
        read
    };
    for (i, sid) in ids.iter().enumerate() {
        let added = json!({ "header": { "styleSheetId": sid, "origin": "regular", "ownerNode": 4, "sourceURL": "", "isConstructed": false, "disabled": false } });
        let cmds = engine.handle_event("CSS.styleSheetAdded", &added, 100 + i as u64);
        run(&mut engine, cmds, 1, 100);
    }
    // The heartbeat marks all ten dirty; each tick re-reads at most a few, the rest wait.
    let mut reread = std::collections::BTreeSet::new();
    for k in 0..10u64 {
        let cmds = engine.tick(2000 + k * 10);
        let read = run(&mut engine, cmds, 2, 2000 + k * 10);
        assert!(read.iter().filter(|s| s.starts_with('S')).count() <= 4, "at most 4 per tick: {read:?}");
        reread.extend(read);
    }
    for sid in &ids {
        assert!(reread.contains(sid), "{sid} was deferred and then read: {reread:?}");
    }
}

#[test]
fn a_same_document_navigation_is_the_url_of_later_keyframes() {
    // pushState: a `nav` event, and every later keyframe of the document (a periodic refresh, a
    // joiner's) carries the new URL, never the one the document was read with.
    let mut page = Page { body: vec![(10, "p", "home".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, keyframe_interval_ms: 500, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    tick(&mut engine, &mut page, 100);
    assert!(engine.has_keyframe());
    engine.handle_event("Page.navigatedWithinDocument", &json!({ "frameId": "top", "url": "https://app.test/results?q=x" }), 200);
    page.body[0].2 = "results".into();
    engine.handle_event("DOM.characterDataModified", &json!({ "nodeId": 1010 }), 300);
    tick(&mut engine, &mut page, 2000); // past the keyframe interval: a refresh keyframe
    let sink = engine.sink();
    let urls: Vec<(&str, String)> = sink
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Kf(k) => Some(("kf", k.frame.url.clone())),
            EventPayload::Nav(n) => Some(("nav", n.url.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(urls.first(), Some(&("kf", "https://app.test/".to_string())), "{urls:?}");
    assert!(urls.len() >= 3, "a nav and a later keyframe: {urls:?}");
    for (what, url) in &urls[1..] {
        assert_eq!(url, "https://app.test/results?q=x", "{what} after the pushState: {urls:?}");
    }
}

/// An event belongs to the document it came from: a read in flight when the main frame commits a
/// new document answers with the new document's nodes, which must never be emitted as mutations
/// of the old epoch (replays got the new `<head>` content under the old root, before the new
/// keyframe). The new keyframe is the truth for them.
#[test]
fn a_read_racing_a_navigation_never_adds_to_the_old_epoch() {
    let mut page = Page { body: vec![(10, "p", "first site".into())], input_value: String::new() };
    let mut engine = shown_engine(&mut page);
    let old_epoch = engine.sink().events.iter().find_map(|e| match &e.payload { EventPayload::Kf(k) => Some(k.epoch), _ => None }).unwrap();
    // A change is read as a subtree; while that read is in flight, the main frame commits.
    engine.handle_event("DOM.childNodeInserted", &json!({ "parentNodeId": 6, "previousNodeId": 10, "node": { "nodeId": 30, "backendNodeId": 30, "nodeType": 1, "localName": "p", "nodeName": "P" } }), 150);
    let in_flight = engine.tick(160);
    assert!(engine.read_in_flight(), "a subtree read is in flight");
    engine.handle_event("Page.frameNavigated", &json!({ "frame": { "id": "main", "url": "https://other.test/", "loaderId": "L2" } }), 170);
    // The read answers with the new document's content.
    page.body = vec![(40, "meta", String::new()), (41, "title", "second".into()), (42, "p", "second site".into())];
    answer(&mut engine, &mut page, in_flight, 180);
    engine.handle_event("Page.lifecycleEvent", &json!({ "frameId": "main", "loaderId": "L2", "name": "firstPaint", "timestamp": 1.0 }), 190);
    for t in [200u64, 260, 320, 400] {
        tick(&mut engine, &mut page, t);
    }
    let sink = engine.sink();
    // (A read is stamped at its start, before the commit: what it read is still not the old
    // document's.)
    let late: Vec<String> = sink
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Mut(m) if m.epoch == old_epoch && m.add.iter().any(|a| [40, 41, 42].contains(&a.n.id())) => Some(format!("{:?}", m.add)),
            _ => None,
        })
        .collect();
    assert!(late.is_empty(), "the old epoch gains no nodes after the commit: {late:?}");
    let kfs: Vec<u32> = sink.events.iter().filter_map(|e| match &e.payload { EventPayload::Kf(k) => Some(k.epoch), _ => None }).collect();
    assert!(kfs.len() >= 2 && kfs.last() != Some(&old_epoch), "the new document has its own keyframe: {kfs:?}");
}

/// `rec <url>`: the first read can start on the tab's empty document and be answered after the
/// requested page committed, with that page. The commit's own read must not make it a second
/// document: one load is one page.
#[test]
fn a_first_read_overtaken_by_the_commit_does_not_make_two_pages() {
    let mut page = Page { body: vec![(10, "p", "todo".into())], input_value: String::new() };
    let opts = RecordOpts { url: Some("https://app.test/".into()), canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    // Reads start once a document painted: here the tab's empty document, done loading.
    assert!(engine.tick(4).is_empty() || !engine.read_in_flight(), "no read before a paint");
    engine.handle_event("Page.frameStoppedLoading", &json!({ "frameId": "top" }), 6);
    let in_flight = engine.tick(8);
    assert!(engine.read_in_flight(), "the first read is in flight");
    engine.handle_event("Page.frameNavigated", &json!({ "frame": { "id": "main", "url": "https://app.test/", "loaderId": "L1" } }), 9);
    engine.handle_event("Page.lifecycleEvent", &json!({ "frameId": "main", "loaderId": "L1", "name": "firstPaint" }), 11);
    answer(&mut engine, &mut page, in_flight, 12);
    for t in [20u64, 60, 200, 400] {
        tick(&mut engine, &mut page, t);
    }
    let fin = engine.finalize_commands(500);
    answer(&mut engine, &mut page, fin, 500);
    engine.end(500);
    let sink = engine.sink();
    let kfs = sink.events.iter().filter(|e| matches!(e.payload, EventPayload::Kf(_))).count();
    let navs = sink.events.iter().filter(|e| matches!(e.payload, EventPayload::Nav(_))).count();
    assert_eq!((kfs, navs), (1, 0), "one keyframe, no second document");
}

/// Media (tile frames, sound) are stamped at capture time and, at an equal `t`, follow state.
/// A page's media never cross into another page: the new document starts after the media
/// already sent (frames that show the previous page), and its own media start at its `nav`.
#[test]
fn media_never_cross_a_page_boundary() {
    let mut page = Page { body: vec![(10, "p", "first".into())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    assert_eq!(engine.read_stats().keyframes, 1);
    engine.handle_event("Page.frameNavigated", &json!({ "frame": { "id": "main", "url": "https://other.test/", "loaderId": "L2" } }), 100);
    page.body = vec![(10, "p", "second".into())];
    engine.handle_event("Page.lifecycleEvent", &json!({ "frameId": "main", "loaderId": "L2", "name": "firstPaint" }), 110);
    // The previous page's pixels until the new one paints: captured at 150, sent before the
    // new document's read (stamped 120) lands.
    engine.audio(150, vec![1, 0, 7], 48_000, 2, 20, 20);
    for t in [120u64, 200, 300] {
        tick(&mut engine, &mut page, t);
    }
    assert_eq!(engine.read_stats().keyframes, 2);
    // The new page's media, captured before its timeline began.
    engine.audio(115, vec![1, 0, 8], 48_000, 2, 20, 20);
    let fin = engine.finalize_commands(400);
    answer(&mut engine, &mut page, fin, 400);
    engine.end(400);
    let sink = engine.sink();
    let mut events = sink.events.clone();
    domcast_format::sort_events(&mut events);
    let nav = events.iter().position(|e| matches!(e.payload, EventPayload::Nav(_))).expect("a nav");
    let auds: Vec<usize> = events.iter().enumerate().filter(|(_, e)| matches!(e.payload, EventPayload::Aud(_))).map(|(i, _)| i).collect();
    assert_eq!(auds.len(), 2);
    assert!(auds[0] < nav && auds[1] > nav, "old page's media before the nav, new page's after: {:?}", events.iter().map(|e| (e.t, e.payload.code())).collect::<Vec<_>>());
    let meta = sink.meta.as_ref().unwrap();
    assert_eq!(meta.pages.last().unwrap().t, events[nav].t, "the page starts at its nav");
}

/// A redirected resource is the page's under the URL it asked for: `<img src="/raw/logo.svg">`
/// answered by a redirect to another host keeps its bytes under both URLs (the element's
/// attribute is the first one). They were kept under the last URL only, so the image was dropped.
#[test]
fn a_redirected_response_is_kept_under_every_url_of_its_chain() {
    let mut page = Page { body: vec![(10, "p", "hello".into())], input_value: String::new() };
    let mut engine = shown_engine(&mut page);
    let (from, to) = ("https://github.com/o/r/raw/master/logo.svg", "https://raw.githubusercontent.com/o/r/master/logo.svg");
    engine.handle_event("Network.requestWillBeSent", &json!({ "requestId": "9", "request": { "url": from } }), 200);
    engine.handle_event("Network.requestWillBeSent", &json!({ "requestId": "9", "request": { "url": to }, "redirectResponse": { "url": from, "status": 302 } }), 210);
    engine.handle_event("Network.responseReceived", &json!({ "requestId": "9", "type": "Image", "response": { "url": to, "status": 200, "mimeType": "image/svg+xml" } }), 220);
    let cmds = engine.handle_event("Network.loadingFinished", &json!({ "requestId": "9" }), 230);
    answer(&mut engine, &mut page, cmds, 230);
    let keys: Vec<&str> = engine.sink().assets.iter().map(|a| a.0.as_str()).collect();
    assert!(keys.contains(&to), "{keys:?}");
    assert!(keys.contains(&from), "the URL the page asked for has the bytes: {keys:?}");
}

/// A new document's read that waits only for its first sheet texts becomes the keyframe when
/// they arrive (`held_kf`): the pixel elements of that keyframe start their capture then, as
/// after any read. (The screencast start was left queued until the next full read, which a
/// short page visit never reached: its canvas had no tiles.)
#[cfg(feature = "tiles")]
#[test]
fn a_held_keyframe_starts_the_capture_of_its_pixel_elements() {
    let mut page = Page { body: vec![(10, "p", "a".into()), (30, "canvas", String::new()), (40, "style", "p{}".into())], input_value: String::new() };
    let mut engine = RecorderEngine::with_sink(RecordOpts { url: None, ..Default::default() }, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    // The page's sheet is announced before the first read; its text is not in yet.
    let added = json!({ "header": { "styleSheetId": "S1", "origin": "regular", "ownerNode": 40, "sourceURL": "" } });
    let mut text_reads = Vec::new();
    for c in engine.handle_event("CSS.styleSheetAdded", &added, 5) {
        if matches!(c.followup, Followup::SheetSource { .. }) { text_reads.push(c) } else { answer(&mut engine, &mut page, vec![c], 5); }
    }
    assert!(!text_reads.is_empty(), "the sheet's text is read");
    let mut q = engine.tick(10);
    while !q.is_empty() {
        let c = q.remove(0);
        if matches!(c.followup, Followup::SheetSource { .. }) { text_reads.push(c); continue; }
        let more = match c.followup {
            Followup::StructureA => engine.handle_response(c.followup, Ok(&page.document()), 10),
            Followup::Values => engine.handle_response(c.followup, Ok(&page.snapshot()), 10),
            Followup::Metrics => engine.handle_response(c.followup, Ok(&json!({ "cssVisualViewport": { "pageX": 0, "pageY": 0 } })), 10),
            Followup::Painted => engine.handle_response(c.followup, Ok(&json!({ "result": { "value": true } })), 10),
            Followup::Scrollbar => engine.handle_response(c.followup, Ok(&json!({ "result": { "value": { "w": 0, "fonts": [] } } })), 10),
            f => engine.handle_response(f, Err(()), 10),
        };
        for (i, m) in more.into_iter().enumerate() {
            q.insert(i, m);
        }
    }
    assert!(!engine.has_keyframe(), "the read waits for the sheet's text");
    // The texts arrive; every command that follows (the sheet's own follow-ups, then the
    // keyframe's) is collected.
    let mut q: Vec<CdpCommand> = text_reads.into_iter().flat_map(|c| engine.handle_response(c.followup, Ok(&json!({ "text": "p{color:red}" })), 20)).collect();
    let mut methods = Vec::new();
    while !q.is_empty() {
        let c = q.remove(0);
        methods.push(c.method.clone());
        assert!(methods.len() < 100, "{methods:?}");
        for (i, m) in engine.handle_response(c.followup, Err(()), 20).into_iter().enumerate() {
            q.insert(i, m);
        }
    }
    assert!(engine.has_keyframe(), "the held read became the keyframe: {methods:?}");
    let methods: Vec<&str> = methods.iter().map(String::as_str).collect();
    assert!(methods.contains(&"Page.startScreencast"), "the canvas's capture starts with its keyframe: {methods:?}");
}

/// A read asks every child frame at once (each answers in its own process), handles the answers
/// one frame after the other, a frame that changed meanwhile read again included, and shows them
/// all together.
#[test]
fn child_frames_are_read_at_once_and_shown_together() {
    let mut page = Page { body: vec![(20, "iframe", String::new()), (30, "iframe", String::new()), (40, "iframe", String::new())], input_value: String::new() };
    let opts = RecordOpts { url: None, canvas_fps: 0, ..Default::default() };
    let mut engine = RecorderEngine::with_sink(opts, "2026-12-21T00:00:00Z", Collect::default());
    let setup = engine.setup_commands();
    answer(&mut engine, &mut page, setup, 0);
    tick(&mut engine, &mut page, 10);
    assert!(engine.has_keyframe());
    for (s, f) in [("S1", "F20"), ("S2", "F30"), ("S3", "F40")] {
        let attached = json!({ "sessionId": s, "targetInfo": { "type": "iframe", "targetId": f }, "waitingForDebugger": true });
        for c in engine.handle_event("Target.attachedToTarget", &attached, 100) {
            engine.handle_response(c.followup, Ok(&json!({})), 100);
        }
    }
    let before = engine.sink().events.len();
    let cmds = engine.tick(300);
    let docs = |s: &str| cmds.iter().filter(|c| c.session.as_deref() == Some(s) && c.pipelined).count();
    assert_eq!((docs("S1"), docs("S2"), docs("S3")), (3, 3, 3), "every frame's read goes out in the first batch");
    // S2 changes between its two structure reads once; S3 is gone.
    let mut s2_reads = 0;
    let mut order = Vec::new();
    let mut queue = cmds;
    while !queue.is_empty() {
        let cmd = queue.remove(0);
        let more = match cmd.session.clone().as_deref() {
            None => {
                answer(&mut engine, &mut page, vec![cmd], 300);
                Vec::new()
            }
            Some("S3") => engine.handle_response(cmd.followup, Err(()), 300),
            Some(s) => {
                // Asset byte reads (the frame's resource list) take their own queue.
                if !cmd.is_asset_read() {
                    order.push(s.to_string());
                }
                let r = if cmd.method == "DOM.getDocument" {
                    s2_reads += usize::from(s == "S2");
                    let text = if s == "S1" { "frame one" } else if s2_reads == 1 { "frame two, early" } else { "frame two" };
                    Page { body: vec![(10, "p", text.into())], input_value: String::new() }.document()
                } else {
                    json!({ "strings": [], "documents": [] })
                };
                engine.handle_response(cmd.followup, Ok(&r), 300)
            }
        };
        for (i, c) in more.into_iter().enumerate() {
            queue.insert(i, c);
        }
    }
    assert_eq!(order, ["S1", "S1", "S1", "S2", "S2", "S2", "S2", "S2", "S2"], "one frame's answers, its second try included, before the next one's");
    let shown: Vec<String> = engine.sink().events[before..].iter().map(|e| serde_json::to_string(e).unwrap()).filter(|e| e.contains("frame ")).collect();
    assert!(shown.iter().all(|e| !e.contains("early")), "{shown:?}");
    let ts: BTreeSet<u64> = engine.sink().events[before..].iter().filter(|e| serde_json::to_string(e).unwrap().contains("frame ")).map(|e| e.t).collect();
    assert_eq!(ts.len(), 1, "both frames at one time: {shown:?}");
    assert!(shown.concat().contains("frame one") && shown.concat().contains("frame two"), "{shown:?}");
    assert_eq!(engine.read_stats().unreadable_frames, 1);
}
