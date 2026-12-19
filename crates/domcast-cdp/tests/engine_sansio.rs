//! The state-based recording engine without a browser: a scripted fake page answers CDP
//! state reads; the sink stream is checked, including the stop-time self-check.

use domcast_cdp::engine::{CdpCommand, EventSink, Followup, RecordOpts, RecorderEngine};
use domcast_format::{DcastEvent, DcastMeta, EventPayload, FrameSnapshot};
use serde_json::{Value, json};

#[derive(Default)]
struct Collect {
    events: Vec<DcastEvent>,
    assets: Vec<(String, String, usize)>,
    meta: Option<DcastMeta>,
    final_state: Option<(u32, FrameSnapshot)>,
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
}

/// A fake page: `body` children as (backendNodeId, tag, text).
struct Page {
    body: Vec<(u64, &'static str, String)>,
    input_value: String,
}

impl Page {
    fn document(&self) -> Value {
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
        json!({ "strings": [self.input_value], "documents": [{ "nodes": {
            "backendNodeId": input.into_iter().collect::<Vec<_>>(),
            "inputValue": { "index": if input.is_some() { json!([0]) } else { json!([]) }, "value": [0] } }, "layout": {} }] })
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
            Followup::Subtree { root } => {
                reads += 1;
                find_node(&page.document()["root"], u64::from(root)).map(|n| json!({ "node": n }))
            }
            Followup::NodeContent { id } => find_node(&page.document()["root"], u64::from(id)).map(|mut n| {
                n.as_object_mut().unwrap().remove("children");
                json!({ "node": n })
            }),
            Followup::Take { .. } => Some(json!({ "result": { "objectId": "handle-20" } })),
            Followup::Node { .. } => Some(json!({ "node": { "backendNodeId": 20 } })),
            Followup::ValueObject { id } => Some(json!({ "object": { "objectId": format!("node-{id}") } })),
            Followup::ValueRead { .. } => Some(json!({ "result": { "value": { "v": page.input_value, "x": 0, "y": 0 } } })),
            Followup::SubtreeDone | Followup::Scrollbar => Some(json!({ "result": { "value": 0 } })),
            Followup::ReadyState => Some(json!({ "result": { "value": "complete" } })),
            Followup::Fonts => Some(json!({ "result": { "value": "loaded" } })),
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
    tick(&mut engine, &mut page, 10); // fonts become ready
    assert_eq!(tick(&mut engine, &mut page, 100), 1, "first state read");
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
    assert_eq!(engine.read_stats().drift, 1);

    let fin = engine.finalize_commands();
    answer(&mut engine, &mut page, fin, 1600);
    engine.end(1600);

    let sink = engine.sink();
    assert_eq!(sink.events[0].t, 0);
    assert!(matches!(sink.events[0].payload, EventPayload::Kf(_)));
    assert!(sink.events.windows(2).all(|w| w[0].t <= w[1].t), "non-decreasing t");
    let muts: Vec<_> = sink.events.iter().filter_map(|e| match &e.payload { EventPayload::Mut(m) => Some(m.clone()), _ => None }).collect();
    assert!(muts[0].txt.contains(&(1010, "hello world".to_string())), "{muts:?}");
    assert!(muts[0].add.iter().any(|a| a.n.id() == 30));
    assert!(muts.iter().any(|m| m.txt.contains(&(1010, "raced".to_string()))));
    let first_mut_t = sink.events.iter().find(|e| matches!(e.payload, EventPayload::Mut(_))).unwrap().t;
    assert_eq!(first_mut_t, engine.timeline_ms(200), "stamped at the read's start");
    assert!(muts.iter().any(|m| m.txt.contains(&(1010, "silent".to_string()))));
    assert!(sink.events.iter().any(|e| matches!(&e.payload, EventPayload::Inp(i) if i.id == 20 && i.val.as_deref() == Some("typed"))));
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
                Followup::ReadyState => Some(json!({ "result": { "value": "complete" } })),
                Followup::Fonts => Some(json!({ "result": { "value": "loaded" } })),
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
    let fin = engine.finalize_commands();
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
    assert!(methods.iter().any(|m| m == "DOM.getDocument"), "{methods:?}");
    assert!(methods.iter().any(|m| m == "CSS.getStyleSheetText"), "sheets re-read: {methods:?}");
    assert!(methods.iter().any(|m| m == "DOM.getTopLayerElements"), "top layer re-read: {methods:?}");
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
                Followup::Values => engine.handle_response(cmd.followup, Ok(&page.snapshot()), now),
                Followup::SheetSource { .. } => engine.handle_response(cmd.followup, Ok(&json!({ "text": format!("p{{color:#{:06x}}}", now) })), now),
                Followup::Fonts => engine.handle_response(cmd.followup, Ok(&json!({ "result": { "value": "loaded" } })), now),
                f => engine.handle_response(f, Err(()), now),
            };
            for (i, c) in more.into_iter().enumerate() {
                q.insert(i, c);
            }
        }
        (sent, reads)
    };
    // The heartbeat: a full read plus a re-read of every sheet. It completes.
    let (sent, reads) = run_tick(&mut engine, 2000);
    assert_eq!(reads, 1, "the full read ran ({sent} commands)");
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
    // The next tick's state read starts normally.
    engine.handle_event("DOM.childNodeInserted", &json!({}), 150);
    let before = engine.read_stats().started;
    tick(&mut engine, &mut page, 200);
    assert!(engine.read_stats().started > before, "reads go on");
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
    engine.handle_event("Page.loadEventFired", &json!({}), 120);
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
