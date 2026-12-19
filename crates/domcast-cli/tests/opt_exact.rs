//! `opt` changes bytes, never pixels: real pages recorded in Chrome, replayed from the recording
//! and from its `opt` output, compared pixel by pixel; and `verify --browser` fails a file that
//! lost a font the page was drawn with. Skipped when Chrome is missing.

use domcast_cdp::{CdpClient, CdpRecorder, ChromeLaunchOpts, EphemeralServer, RecordOpts, find_chrome_binary, launch_chrome, verify_in_browser};
use domcast_format::{DcastArchive, for_each_sheet_text};
use domcast_opt::{OptimizeOpts, OptimizeStats, optimize};
use serde_json::json;
use std::collections::HashMap;
use std::time::Duration;

const PLAYER: &str = include_str!("../assets/player.min.js");
/// Geist (SIL Open Font License 1.1, fixtures/geist-OFL.txt).
const GEIST: &[u8] = include_bytes!("fixtures/geist-latin.woff2");

/// Fonts named every way CSS can name them, one family each; drawn characters that are not in
/// the page's text. (`Slow` swaps in after the first paint.)
const FONTS: &str = r#"<style>
@font-face{font-family:Short;src:url(1.woff2)} @font-face{font-family:Var;src:url(2.woff2)}
@font-face{font-family:"Var Short";src:url(3.woff2);font-weight:100 900} @font-face{font-family:Attr;src:url(4.woff2)}
@font-face{font-family:Escaped;src:url(5.woff2)} @font-face{font-family:Late;src:url(6.woff2);font-display:swap}
@font-face{font-family:Never;src:url(7.woff2)}
:root{--s:Var;--t:"Var Short"} body{margin:8px;font-size:22px} p{margin:4px 0}
.a{font:600 40px/1 Short} .b{font-family:var(--s)} .c{font:700 30px/1.2 var(--t)} .e{font-family:Esc\61 ped} .n{font-family:Never}
</style><link rel=preload as=font crossorigin href=2.woff2><p class=a>shorthand<p class=b>variable<p class=c>both<svg width=300 height=30><text y=22 font-family=Attr>attribute</text></svg>
<p class=e>escaped<p id=l>late</p><script>setTimeout(()=>{document.getElementById('l').style.font='24px Late'},300)</script>"#;

const DRAWN: &str = r#"<style>@font-face{font-family:G;src:url(1.ttf)}
body{margin:8px;font-size:24px;font-family:G} p{margin:4px 0} .u{text-transform:uppercase} .q::before{content:"\201C\A9 "} .q::after{content:'\2192'attr(data-x)}
.e{width:90px;overflow:hidden;white-space:nowrap;text-overflow:ellipsis} .s{font-variant-caps:small-caps}
.k{counter-reset:k 41} .k::after{counter-increment:k;content:counter(k,upper-roman)counter(k)}
</style><p class=u>upper<p class=q data-x="J&amp;K">quoted<p class=e>a cut line of text<p class=s>small<p class=k>count
<ol start=7><li>one<li>two</ol><q>quote</q><p>cafe&#x301;"#;

async fn record(page: &str) -> DcastArchive {
    record_with(page, GEIST.to_vec()).await
}

/// (`ttf`: a font file served as /1.ttf.)
async fn record_with(page: &str, ttf: Vec<u8>) -> DcastArchive {
    let mut routes = HashMap::new();
    routes.insert("/".to_string(), ("text/html; charset=utf-8".to_string(), format!("<!doctype html>{page}").into_bytes()));
    for i in 1..8 {
        routes.insert(format!("/{i}.woff2"), ("font/woff2".to_string(), GEIST.to_vec()));
    }
    routes.insert("/1.ttf".to_string(), ("font/ttf".to_string(), ttf));
    let server = EphemeralServer::start(routes).await.unwrap();
    // Platform fonts off: text that lost its web font must not be drawn by a packed one.
    let recorder = CdpRecorder::start(RecordOpts { url: Some(format!("{}/", server.base_url)), platform_fonts: false, ..Default::default() }).await.expect("start");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let a = recorder.stop().await.expect("stop");
    server.shutdown();
    DcastArchive::decode(&a.encode().unwrap()).unwrap()
}

/// The last frame of each file, in a fresh player.
async fn shots(files: &[Vec<u8>]) -> Vec<Vec<u8>> {
    use base64::Engine;
    let html = "<!doctype html><link rel=icon href='data:,'><style>html,body{margin:0;overflow:hidden}#m{width:1280px;height:800px}</style><script src=/player.min.js></script><div id=m></div><script>
window.shot = async (i) => { window.p?.destroy(); m.innerHTML = ''; p = await domcast.createPlayer(m, { src: '/f' + i, fit: 'none' }); await p.seek(1e9);
  await m.querySelector('iframe').contentDocument.fonts.ready; await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))); return true; };</script>";
    let mut routes = HashMap::new();
    routes.insert("/".to_string(), ("text/html".to_string(), html.as_bytes().to_vec()));
    routes.insert("/player.min.js".to_string(), ("application/javascript".to_string(), PLAYER.as_bytes().to_vec()));
    for (i, f) in files.iter().enumerate() {
        routes.insert(format!("/f{i}"), ("application/octet-stream".to_string(), f.clone()));
    }
    let server = EphemeralServer::start(routes).await.unwrap();
    let chrome = launch_chrome(&ChromeLaunchOpts { viewport_w: 1280, viewport_h: 800, initial_url: Some("about:blank".into()), ..Default::default() }).await.unwrap();
    let ws = chrome.page_targets().await.unwrap().into_iter().find_map(|t| t.web_socket_debugger_url).expect("a page");
    let c = CdpClient::connect(&ws).await.unwrap();
    let mut rx = c.subscribe();
    c.call("Page.enable", json!({})).await.unwrap();
    c.call("Emulation.setDeviceMetricsOverride", json!({ "width": 1280, "height": 800, "deviceScaleFactor": 1, "mobile": false })).await.unwrap();
    c.call("Page.navigate", json!({ "url": format!("{}/", server.base_url) })).await.unwrap();
    while rx.recv().await.unwrap().method != "Page.loadEventFired" {}
    let mut out = Vec::new();
    for i in 0..files.len() {
        c.eval_json(None, &format!("shot({i})"), true, Duration::from_secs(20)).await.unwrap();
        let r = c.call("Page.captureScreenshot", json!({ "format": "png" })).await.unwrap();
        out.push(base64::engine::general_purpose::STANDARD.decode(r["data"].as_str().unwrap()).unwrap());
        if let Some(d) = std::env::var_os("KEEP") {
            std::fs::write(std::path::Path::new(&d).join(format!("{}-{i}.png", files.len())), &out[i]).unwrap();
        }
    }
    c.close();
    chrome.shutdown().await;
    server.shutdown();
    out
}

/// `a` without the `@font-face` rules of `families`, and so without their fonts.
fn without_faces(a: &DcastArchive, families: &[&str]) -> Vec<u8> {
    let mut a = a.clone();
    for_each_sheet_text(&mut a.doc, |css| {
        let mut out = String::new();
        for (i, part) in css.split("@font-face{").enumerate() {
            let (rule, rest) = part.split_once('}').filter(|_| i > 0).unwrap_or(("", part));
            if i > 0 && !families.iter().any(|f| rule.starts_with(&format!("font-family:{f};"))) {
                out.push_str(&format!("@font-face{{{rule}}}"));
            }
            out.push_str(rest);
        }
        *css = out;
    });
    a.encode().unwrap()
}

/// `opt` draws the same pixels as its input.
async fn exact(a: &DcastArchive) -> OptimizeStats {
    let (opt, stats) = optimize(a, &OptimizeOpts::default()).unwrap();
    // The control: no web font at all, so a test that cannot see a difference fails.
    let none = without_faces(a, &["Short", "Var", "\"Var Short\"", "Attr", "Escaped", "Late", "G"]);
    let png = shots(&[a.encode().unwrap(), opt.encode().unwrap(), none]).await;
    assert!(png[0] != png[2], "the fonts do not show");
    assert!(png[0] == png[1], "opt draws other pixels than its input ({stats:?})");
    stats
}

#[tokio::test(flavor = "multi_thread")]
async fn opt_keeps_every_font_the_page_was_drawn_with() {
    if find_chrome_binary().is_err() {
        return eprintln!("skipping: Chrome not found");
    }
    exact(&record(FONTS).await).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn opt_keeps_every_glyph_the_page_was_drawn_with() {
    if find_chrome_binary().is_err() {
        return eprintln!("skipping: Chrome not found");
    }
    // A font file big enough to be subset (Geist's WOFF2 stays whole: its subset is no smaller).
    let Some(font) = ["/System/Library/Fonts/Supplemental/Georgia.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"].iter().find_map(|p| std::fs::read(p).ok()) else {
        return eprintln!("skipping: a host without fonts");
    };
    assert_eq!(exact(&record_with(DRAWN, font).await).await.fonts_subsetted, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn verify_fails_a_file_that_lost_a_font() {
    if find_chrome_binary().is_err() {
        return eprintln!("skipping: Chrome not found");
    }
    let a = record(FONTS).await;
    let good = a.encode().unwrap();
    let r = verify_in_browser(&a, &good, PLAYER).await.unwrap();
    assert!(r.passed, "{r:?}");
    // What `opt` wrote when it judged fonts by `font-family:` declarations; and one face only.
    for lost in [&["Short", "Var", "\"Var Short\"", "Escaped"][..], &["Late"]] {
        let bytes = without_faces(&a, lost);
        let r = verify_in_browser(&DcastArchive::decode(&bytes).unwrap(), &bytes, PLAYER).await.unwrap();
        let said = format!("{:?}", r.state_checks);
        assert!(!r.passed && lost.iter().all(|f| said.contains(f.trim_matches('"'))), "{r:?}");
        assert!(!said.contains("Never") && !said.contains("Attr"), "{said}");
    }
}

/// A font is asked of a replay only while the page has it: not once the page removed the sheet
/// or the frame that declared it. A frame's font is found in the frame.
#[tokio::test(flavor = "multi_thread")]
async fn verify_passes_a_page_that_dropped_a_font_itself() {
    if find_chrome_binary().is_err() {
        return eprintln!("skipping: Chrome not found");
    }
    let frame = |id: &str, fam: &str, n: u32| format!("<iframe id={id} srcdoc='<style>@font-face{{font-family:{fam};src:url({n}.woff2)}}</style><p style=font-family:{fam}>in a frame'></iframe>");
    let page = format!(
        "<style id=s>@font-face{{font-family:Gone;src:url(1.woff2)}}</style><p style='font-family:Gone'>text{}{}<script>setTimeout(()=>{{s.remove();f.remove()}},700)</script>",
        frame("f", "GoneFrame", 2),
        frame("k", "Kept", 3)
    );
    let a = record(&page).await;
    let seen = |t: u64| domcast_format::state_at(&a.doc, Some(t)).unwrap().1.webfonts;
    let end = a.doc.computed_duration_ms();
    assert!((0..=end).step_by(20).any(|t| seen(t) == ["Gone", "GoneFrame", "Kept"]), "{:?}", seen(end));
    assert_eq!(seen(end), ["Kept"]);
    let r = verify_in_browser(&a, &a.encode().unwrap(), PLAYER).await.unwrap();
    assert!(r.passed, "{r:?}");
}
