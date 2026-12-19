//! Text that a page adds after its first frame, in a font request no read has seen, gets its
//! platform face with the next reads, not with the next full read (which may come only at stop).
//! Found on docs.stripe.com: a search result's code block (Menlo 400/500, its URL at 600) is
//! added by subtree reads; Menlo-Bold was mapped 1.5 s later, so the replay drew the URL with
//! Menlo-Regular (the page sets `font-synthesis: style`, no synthetic bold).
#![cfg(feature = "native")]

use domcast_cdp::{CdpRecorder, EphemeralServer, RecordOpts, find_chrome_binary};
use domcast_format::EventPayload;
use std::collections::HashMap;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn added_text_gets_its_platform_face_without_a_full_read() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping: Chrome not found");
        return;
    }
    if !std::path::Path::new("/System/Library/Fonts/Menlo.ttc").exists() {
        eprintln!("skipping: needs macOS's Menlo (Regular and Bold faces)");
        return;
    }
    let page = r#"<!doctype html><style>pre { font: 400 13px Menlo, monospace; font-synthesis: style }</style>
<pre id=a>curl https://example.com</pre><script>
setTimeout(() => { const b = document.createElement('pre'); b.style.fontWeight = '600'; b.textContent = 'curl -d payment_intent=pi_xxx'; document.body.append(b); }, 1500);
</script>"#;
    let mut routes = HashMap::new();
    routes.insert("/".to_string(), ("text/html; charset=utf-8".to_string(), page.as_bytes().to_vec()));
    let server = EphemeralServer::start(routes).await.unwrap();
    let recorder = CdpRecorder::start(RecordOpts { url: Some(format!("{}/", server.base_url)), ..Default::default() }).await.expect("start");
    tokio::time::sleep(Duration::from_millis(3500)).await;
    let archive = recorder.stop().await.expect("stop");
    server.shutdown();

    let events = &archive.doc.events;
    let added = events
        .iter()
        .find(|e| matches!(&e.payload, EventPayload::Mut(m) if serde_json::to_string(&m.add).unwrap().contains("payment_intent")))
        .map(|e| e.t)
        .expect("the added text is recorded as a mutation");
    let bold = events
        .iter()
        .find(|e| match &e.payload {
            EventPayload::Mut(m) => m.fonts.as_deref().is_some_and(|f| f.contains("Menlo-Bold")),
            EventPayload::Kf(k) => k.frame.fonts.as_deref().is_some_and(|f| f.contains("Menlo-Bold")),
            _ => false,
        })
        .map(|e| e.t)
        .expect("Menlo-Bold is mapped");
    let end = events.last().unwrap().t;
    eprintln!("text added at {added} ms, Menlo-Bold mapped at {bold} ms, recording ends at {end} ms");
    // A font snapshot and two font reads after the subtree read: a few round trips.
    assert!(bold >= added && bold <= added + 500, "Menlo-Bold mapped at {bold} ms for text added at {added} ms (ends {end} ms)");
}
