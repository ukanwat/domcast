//! Regression tests for the REVIEW-W25 blockers, against real Chrome (skipped without it).
#![cfg(feature = "native")]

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
