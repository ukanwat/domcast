//! Regression tests for the REVIEW-W25 blockers, against real Chrome (skipped without it).
#![cfg(feature = "native")]

use domcast_cdp::engine::CdpTransport;
use domcast_cdp::{CdpRecorder, EphemeralServer, RecordOpts, find_chrome_binary};
use domcast_format::{DcastArchive, EventPayload, reconstruct_at};
use std::collections::HashMap;
use std::time::Duration;

fn routes(list: &[(&str, &str, &str)]) -> HashMap<String, (String, Vec<u8>)> {
    list.iter()
        .map(|(p, ct, body)| (p.to_string(), (ct.to_string(), body.as_bytes().to_vec())))
        .collect()
}

async fn record(url: &str, ms: u64) -> (DcastArchive, domcast_cdp::RecordReport) {
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(url.to_string()),
        viewport_w: 800,
        viewport_h: 600,
        canvas_fps: 0,
        ..Default::default()
    })
    .await
    .expect("start");
    tokio::time::sleep(Duration::from_millis(ms)).await;
    recorder.stop_with_report().await.expect("stop")
}

/// The whole document JSON (all keyframes and diffs).
fn doc_json(a: &DcastArchive) -> String {
    serde_json::to_string(&a.doc).unwrap()
}

/// B1: nothing Chrome did not load is fetched; no cookie ever leaves through domcast.
#[tokio::test]
async fn b1_never_fetches_what_chrome_did_not_load() {
    if find_chrome_binary().is_err() {
        return;
    }
    let other = EphemeralServer::start(routes(&[
        ("/internal-secret.svg", "image/svg+xml", "<svg xmlns='http://www.w3.org/2000/svg'>INTERNAL-ADMIN-TOKEN</svg>"),
        ("/lazy-offscreen.png", "image/png", "not really a png"),
    ]))
    .await
    .unwrap();
    let other_url = other.base_url.replace("127.0.0.1", "localhost");
    let page = format!(
        r#"<!doctype html><html><head><style>.never-matches{{background:url({other_url}/internal-secret.svg)}}</style></head>
<body><h1>hostile</h1><div style="height:20000px"></div><img loading="lazy" src="{other_url}/lazy-offscreen.png"></body></html>"#
    );
    let main = EphemeralServer::start(routes(&[(
        "/page",
        "text/html; charset=utf-8\r\nSet-Cookie: session=SECRET123; HttpOnly; Path=/",
        &page,
    )]))
    .await
    .unwrap();
    let (archive, report) = record(&format!("{}/page", main.base_url), 1500).await;
    let hits = other.requests();
    assert!(hits.is_empty(), "the other site must receive nothing: {hits:?}");
    assert!(!doc_json(&archive).contains("internal-secret.svg"), "never-loaded reference stripped, not fetched");
    assert!(archive.doc.assets.values().all(|a| !a.orig_url.as_deref().unwrap_or("").contains("localhost")));
    assert!(
        report.unresolved.iter().any(|u| u.ends_with("/internal-secret.svg")),
        "reported as unresolved: {:?}",
        report.unresolved
    );
}

/// B3: deep DOMs record completely (no silent empty document). Tree walks need stack in
/// proportion to depth, so this runs with the stack size the CLI's runtime uses.
#[test]
fn b3_deep_dom_records_completely() {
    const STACK: usize = 512 * 1024 * 1024;
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_stack_size(STACK)
                .build()
                .unwrap()
                .block_on(b3_deep_dom())
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn b3_deep_dom() {
    if find_chrome_binary().is_err() {
        return;
    }
    for depth in [60usize, 200, 1000] {
        let page = format!(
            "<!doctype html><html><head><title>deep {depth}</title></head><body>{}<b id=leaf>leaf at {depth}</b>{}</body></html>",
            "<div>".repeat(depth),
            "</div>".repeat(depth)
        );
        let server = EphemeralServer::start(routes(&[("/", "text/html; charset=utf-8", &page)])).await.unwrap();
        let (archive, report) = record(&format!("{}/", server.base_url), 1200).await;
        assert_eq!(archive.doc.meta.title, format!("deep {depth}"));
        let end = reconstruct_at(&archive.doc, archive.doc.meta.duration_ms).unwrap();
        assert!(end.to_html(end.root_id, depth + 10).contains(&format!("leaf at {depth}")), "depth {depth}");
        assert!(report.self_check.unwrap().ok, "depth {depth}");
        // And the file decodes again (no recursion limit in the codec either).
        DcastArchive::decode(&archive.encode().unwrap()).expect("deep file decodes");
    }
}

/// B4: password / payment / one-time-code values never reach the file, attribute or live.
#[tokio::test]
async fn b4_sensitive_values_are_masked_everywhere() {
    if find_chrome_binary().is_err() {
        return;
    }
    let page = r#"<!doctype html><body>
<input id=pw type=password value="hunter2-attr">
<input id=cc autocomplete="cc-number" value="4111111111111111">
<input id=otp autocomplete="one-time-code" value="987654">
<input id=name value="visible name">
<script>setTimeout(()=>{pw.value='hunter2-live';pw.setAttribute('value','hunter2-attr2');cc.value='5500000000000004'},400)</script>
</body>"#;
    let server = EphemeralServer::start(routes(&[("/", "text/html; charset=utf-8", page)])).await.unwrap();
    let (archive, _) = record(&format!("{}/", server.base_url), 1500).await;
    let json = doc_json(&archive);
    for secret in ["hunter2", "4111111111111111", "5500000000000004", "987654"] {
        assert!(!json.contains(secret), "{secret} leaked");
    }
    assert!(json.contains("visible name"), "ordinary values are kept");
}

/// B5: checkbox and radio state survive an iframe on the page.
#[tokio::test]
async fn b5_checkbox_state_survives_iframes() {
    if find_chrome_binary().is_err() {
        return;
    }
    let page = r#"<!doctype html><body>
<input id=a type=checkbox checked><input id=b type=checkbox><input id=r type=radio name=g checked>
<iframe srcdoc="<p>x</p><input type=checkbox checked id=inner>"></iframe>
</body>"#;
    let server = EphemeralServer::start(routes(&[("/", "text/html; charset=utf-8", page)])).await.unwrap();
    let (archive, _) = record(&format!("{}/", server.base_url), 1500).await;
    let end = reconstruct_at(&archive.doc, archive.doc.meta.duration_ms).unwrap();
    let chk = |sel: &str| {
        let id = end.query_selector_all(sel).unwrap()[0];
        end.inputs.get(&id).and_then(|i| i.chk)
    };
    assert_eq!((chk("#a"), chk("#b"), chk("#r")), (Some(true), Some(false), Some(true)));
    let kf_inputs: Vec<_> = archive
        .doc
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Kf(kf) => Some(kf.frame.inputs.len()),
            _ => None,
        })
        .collect();
    assert!(kf_inputs.iter().all(|n| *n >= 3), "{kf_inputs:?}");
}

/// B2: on a large page, a small change costs a small read: every state of a 100 ms counter is
/// recorded (not one per O(page) read), each stamped when it was read, and nothing waits past
/// the lag bound.
#[test]
fn b2_changes_on_large_pages_are_read_where_they_happen() {
    const STACK: usize = 512 * 1024 * 1024;
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_stack_size(STACK)
                .build()
                .unwrap()
                .block_on(b2_large_page())
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn b2_large_page() {
    if find_chrome_binary().is_err() {
        return;
    }
    // DOMCAST_B2_ROWS: page size (each row is 9 nodes; the review measured up to 51k nodes).
    let n: usize = std::env::var("DOMCAST_B2_ROWS").ok().and_then(|v| v.parse().ok()).unwrap_or(2500);
    let rows: String = (0..n).map(|i| format!("<tr><td>{i}</td><td>a{i}</td><td>b{i}</td><td>c{i}</td></tr>")).collect();
    let page = format!(
        "<!doctype html><title>big</title><div id=t>0</div><table>{rows}</table>\
         <script>let i=0;setInterval(()=>{{t.textContent=++i}},100)</script>"
    );
    let server = EphemeralServer::start(routes(&[("/", "text/html; charset=utf-8", &page)])).await.unwrap();
    let (archive, report) = record(&format!("{}/", server.base_url), 5000).await;
    let reads = &report.reads;
    assert!(report.reads.last_nodes > n * 8, "large page: {} nodes", reads.last_nodes);
    // Distinct counter values the timeline shows.
    let mut seen = std::collections::BTreeSet::new();
    for e in &archive.doc.events {
        if let EventPayload::Mut(m) = &e.payload {
            for (_, text) in &m.txt {
                if let Ok(n) = text.parse::<u32>() {
                    seen.insert(n);
                }
            }
            for a in &m.add {
                if let domcast_format::DomNode::Text { text, .. } = &a.n
                    && let Ok(n) = text.parse::<u32>()
                {
                    seen.insert(n);
                }
            }
        }
    }
    let span = seen.iter().next_back().copied().unwrap_or(0) - seen.iter().next().copied().unwrap_or(0) + 1;
    eprintln!("B2: {} of {span} counter states, reads {reads:?}", seen.len());
    // Between the first and the last diff (the first keyframe's read is excluded).
    assert!(span >= 25, "the counter ran: {span}");
    // Changes are read where they happen: one subtree read per change, each a small fraction
    // of a whole-page read (a ratio, so it holds however loaded the machine is).
    assert!(reads.subtree_reads + reads.full_reads >= seen.len() as u64, "{reads:?}");
    assert!(reads.subtree_reads > 4 * reads.full_reads, "{reads:?}");
    let per_subtree = reads.subtree_ms as f64 / reads.subtree_reads.max(1) as f64;
    let per_full = reads.full_ms as f64 / reads.full_reads.max(1) as f64;
    assert!(per_subtree * 10.0 < per_full, "subtree read {per_subtree:.1} ms vs full read {per_full:.1} ms");
    // Capture rate and lag bound: properties of the shipped (optimized) engine.
    if !cfg!(debug_assertions) {
        assert!(seen.len() * 10 >= span as usize * 9, "{} of {span} states recorded", seen.len());
        assert_eq!(reads.late_reads, 0, "{reads:?}");
    }
    assert_eq!(reads.drift, 0, "{reads:?}");
    assert!(report.self_check.unwrap().ok);
}

/// Reads always complete: pages that edit a stylesheet's rules (CSSOM) on every animation frame and faster (like a
/// fundraising banner) linked to each other, clicked 50 times while recording. Every new
/// document reaches the recording and no state read is left in flight.
#[tokio::test]
async fn reads_complete_across_50_navigations_on_animated_stylesheets() {
    if find_chrome_binary().is_err() {
        return;
    }
    let page = |me: &str, other: &str| {
        format!(
            r#"<!doctype html><html><head><title>{me}</title><style id="s">.x{{color:red}}</style></head><body>
<a id="go" href="/{other}" style="position:fixed;left:0;top:0;width:300px;height:120px;display:block;background:#ddd">go to {other}</a>
<p class="x" style="margin-top:140px">page {me}</p>
<script>let i=0;const sh=document.getElementById('s').sheet;setInterval(()=>{{sh.deleteRule(0);sh.insertRule('.x{{color:rgb('+(i++%255)+',0,0)}}',0)}},4);</script>
</body></html>"#
        )
    };
    let (a, b) = (page("a", "b"), page("b", "a"));
    let server = EphemeralServer::start(routes(&[("/a", "text/html; charset=utf-8", &a), ("/b", "text/html; charset=utf-8", &b)])).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts {
        url: Some(format!("{}/a", server.base_url)),
        viewport_w: 800,
        viewport_h: 600,
        canvas_fps: 0,
        read_pacing: domcast_cdp::ReadPacing::INTERACTIVE,
        ..Default::default()
    })
    .await
    .expect("start");
    let session = recorder.session();
    let t = session.transport();
    // The page's path (retried: an evaluate can fail while a navigation commits).
    let path = || async {
        for _ in 0..40 {
            let p = t
                .send(None, "Runtime.evaluate", serde_json::json!({ "expression": "location.pathname", "returnByValue": true }))
                .await
                .ok()
                .and_then(|r| r["result"]["value"].as_str().map(String::from));
            if let Some(p) = p.filter(|p| !p.is_empty()) {
                return p;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        String::new()
    };
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let mut navigations: usize = 0;
    let mut kf_ms = Vec::new();
    for _ in 0..50 {
        let before = path().await;
        for ty in ["mousePressed", "mouseReleased"] {
            let _ = t
                .send(None, "Input.dispatchMouseEvent", serde_json::json!({ "type": ty, "x": 50, "y": 50, "button": "left", "clickCount": 1 }))
                .await;
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while path().await == before && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_ne!(path().await, before, "click {} navigated (keyframe ms so far {kf_ms:?}); engine {} stats {:?}", navigations + 1, session.read_debug().await, session.read_stats().await);
        navigations += 1;
        let kf0 = session.read_stats().await.keyframes;
        let t_nav = std::time::Instant::now();
        while session.read_stats().await.keyframes == kf0 && t_nav.elapsed() < Duration::from_secs(2) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            session.read_stats().await.keyframes > kf0,
            "navigation {navigations}: no keyframe within 2 s; engine {}",
            session.read_debug().await
        );
        kf_ms.push(t_nav.elapsed().as_millis());
        // A person stays on a page a few hundred ms at least; at a varying moment of its reads.
        tokio::time::sleep(Duration::from_millis(300 + (navigations as u64 * 37) % 200)).await;
    }
    // Settle, then no read is stuck and every document was recorded.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let stuck = session.read_in_flight_info().await;
    assert!(stuck.is_none_or(|(_, _, age)| age < 1000), "a read stuck: {stuck:?}");
    let (archive, report) = recorder.stop_with_report().await.expect("stop");
    server.shutdown();
    let pages = archive.doc.meta.pages.len();
    kf_ms.sort_unstable();
    eprintln!("navigations {navigations}, pages recorded {pages}, navigation -> keyframe ms p50 {} max {}, reads {:?}", kf_ms[kf_ms.len() / 2], kf_ms[kf_ms.len() - 1], report.reads);
    assert!(pages >= navigations, "every navigation's document was recorded ({pages} of {})", navigations + 1);
}
