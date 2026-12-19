//! The platform fonts of nested frames are recorded like the page's: in a same-process frame, a
//! frame in it, and a cross-site one (its own renderer and CDP session), each document with the
//! faces its own text uses, its own default font and its own web fonts. Before, only the top
//! document's were: a frame's text was drawn with the viewer's fonts.
#![cfg(feature = "native")]

use domcast_cdp::{CdpRecorder, EphemeralServer, RecordOpts, find_chrome_binary};
use domcast_format::{DomNode, FrameSnapshot, reconstruct_at};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// The frames in `n`, by the last part of their URL.
fn frames(n: &DomNode, out: &mut HashMap<String, FrameSnapshot>) {
    match n {
        DomNode::Element { children, .. } | DomNode::ShadowRoot { children, .. } => children.iter().for_each(|c| frames(c, out)),
        DomNode::Frame { frame, .. } => {
            out.insert(frame.url.rsplit('/').next().unwrap_or("").to_string(), (**frame).clone());
            frames(&frame.tree, out);
        }
        _ => {}
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nested_frames_have_their_own_platform_fonts() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping: Chrome not found");
        return;
    }
    if !std::path::Path::new("/System/Library/Fonts/Menlo.ttc").exists() {
        eprintln!("skipping: needs macOS's fonts");
        return;
    }
    let html = |s: &str| ("text/html; charset=utf-8".to_string(), format!("<!doctype html><meta charset=utf-8>{s}").into_bytes());
    let cross = EphemeralServer::start(HashMap::from([
        ("/cross".to_string(), html("<p style='font-family:Courier'>cross</p><iframe src=/crosschild></iframe>")),
        ("/crosschild".to_string(), html("<p style='font-family:Didot'>child of cross</p>")),
    ]))
    .await
    .unwrap();
    let there = cross.base_url.replace("127.0.0.1", "localhost");
    // "Menlo" is a web font in the page only.
    let web = std::fs::read("/System/Library/Fonts/Supplemental/Andale Mono.ttf").unwrap();
    let page = EphemeralServer::start(HashMap::from([
        ("/".to_string(), html(&format!("<style>@font-face{{font-family:Menlo;src:url(/web.ttf)}}html{{font-family:Verdana}}</style><p>page</p><p style='font-family:Menlo,Georgia'>x</p><iframe src=/child></iframe><iframe src={there}/cross></iframe>"))),
        ("/child".to_string(), html("<p style='font-family:Menlo'>child</p><p>default</p><iframe src=/grand></iframe><script>setTimeout(()=>{const b=document.createElement('p');b.style.fontFamily='Palatino';b.textContent='late';document.body.append(b)},1200)</script>")),
        ("/web.ttf".to_string(), ("font/ttf".to_string(), web)),
        ("/grand".to_string(), html("<p style='font-family:Futura'>grandchild</p>")),
    ]))
    .await
    .unwrap();
    let recorder = CdpRecorder::start(RecordOpts { url: Some(format!("{}/", page.base_url)), ..Default::default() }).await.expect("start");
    let until = Instant::now() + Duration::from_secs(4);
    tokio::time::sleep_until(until.into()).await;
    let (archive, report) = recorder.stop_with_report().await.expect("stop");
    page.shutdown();
    cross.shutdown();
    assert!(report.self_check.expect("self-check ran").ok);
    let end = reconstruct_at(&archive.doc, archive.doc.meta.duration_ms).unwrap().to_frame_snapshot();
    let mut all = HashMap::new();
    frames(&end.tree, &mut all);
    all.insert("page".to_string(), end);
    let want: [(&str, &[&str], &[&str]); 5] = [
        ("page", &["Verdana"], &["Menlo-Regular", "Courier", "Futura"]),
        ("child", &["Menlo-Regular", "Times-Roman", "Palatino-Roman"], &["Verdana", "Futura"]),
        ("grand", &["Futura-Medium"], &["Menlo-Regular"]),
        ("cross", &["Courier"], &["Didot", "Menlo-Regular"]),
        ("crosschild", &["Didot"], &["Courier"]),
    ];
    for (name, has, not) in want {
        let fonts = all.get(name).unwrap_or_else(|| panic!("no frame {name}")).fonts.clone().unwrap_or_default();
        for ps in has {
            assert!(fonts.contains(&format!("local(\"{ps}\")")), "{name} lacks {ps}: {fonts}");
        }
        for ps in not {
            assert!(!fonts.contains(ps), "{name} has {ps}: {fonts}");
        }
    }
    assert!(all["page"].fonts.as_ref().unwrap().starts_with(":where(:root){font-family:Verdana}"));
    assert!(all["child"].fonts.as_ref().unwrap().starts_with(":where(:root){font-family:Times}"));
    // The late text's face comes as `mut.frameFonts` or with the frame, and is packed.
    for h in all["child"].fonts.as_ref().unwrap().split("dcast://a/").skip(1).map(|s| &s[..16]) {
        assert!(archive.assets.contains_key(h), "{h} is packed");
    }
}
