//! Attaching to a page that already loaded records what recording it from its navigation records:
//! the same assets, the same document and the same pixels. Blink drops a font's and a media
//! file's bytes once it decoded them, so `Page.getResourceContent` has none for a page loaded
//! before the attach; such recordings lost their fonts (with their `@font-face` rules) and media.
#![cfg(all(feature = "native", feature = "tiles"))]

use base64::Engine;
use domcast_cdp::{CdpClient, CdpRecorder, ChromeLaunchOpts, ChromeProcess, EphemeralServer, RecordOpts, RecordReport, find_chrome_binary, launch_chrome};
use domcast_format::{DcastArchive, reconstruct_at};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PLAYER: &str = include_str!("../../domcast-cli/assets/player.min.js");
const MEDIA: &str = include_str!("../../domcast-cli/assets/media.min.js");
const FONT: &[u8] = include_bytes!("fixtures/fonts/geist-latin.woff2");
const CLIP: &[u8] = include_bytes!("fixtures/media/small.webm");
const PNG: &[u8] = include_bytes!("../../domcast-cli/tests/chrome/fixture/grad.png");

#[derive(Clone, Debug)]
struct Hit {
    host: String,
    path: String,
    cookie: Option<String>,
}

/// A server for the test page's files: every response sets a cookie; `hold` (a path) is answered
/// only once released; `gone` paths answer 403.
#[derive(Clone, Default)]
struct Site {
    pages: Arc<HashMap<String, String>>,
    cache: &'static str,
    hits: Arc<Mutex<Vec<Hit>>>,
    gone: Arc<Mutex<BTreeSet<String>>>,
    hold: Option<(String, Arc<tokio::sync::Semaphore>)>,
}

impl Site {
    async fn serve(self, listener: tokio::net::TcpListener) {
        while let Ok((mut s, _)) = listener.accept().await {
            let site = self.clone();
            tokio::spawn(async move {
                let (mut buf, mut n) = (vec![0u8; 16384], 0);
                while !buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf[n..]).await {
                        Ok(0) | Err(_) => return,
                        Ok(k) => n += k,
                    }
                }
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let head = |k: &str| req.lines().find_map(|l| l.split_once(": ").filter(|(h, _)| h.eq_ignore_ascii_case(k)).map(|(_, v)| v.to_string()));
                let target = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let path = target.split('?').next().unwrap_or("/").to_string();
                site.hits.lock().unwrap().push(Hit { host: head("host").unwrap_or_default(), path: target.clone(), cookie: head("cookie") });
                if let Some((p, gate)) = &site.hold
                    && *p == path
                {
                    // The headers are out, the body waits.
                    let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: font/woff2\r\nContent-Length: {}\r\nCache-Control: {}\r\nConnection: close\r\n\r\n", FONT.len(), site.cache).as_bytes()).await;
                    let _ = s.write_all(&FONT[..1000]).await;
                    let _ = gate.acquire().await;
                    let _ = s.write_all(&FONT[1000..]).await;
                    return;
                }
                let page = site.pages.get(&path).map(|b| b.as_bytes().to_vec());
                let (mime, body) = match path.rsplit('.').next().unwrap_or("") {
                    _ if site.gone.lock().unwrap().contains(&path) => ("", Vec::new()),
                    "css" => ("text/css", page.unwrap_or_default()),
                    "svg" => ("image/svg+xml", page.unwrap_or_default()),
                    "vtt" => ("text/vtt", page.unwrap_or_default()),
                    "woff2" => ("font/woff2", FONT.to_vec()),
                    "webm" => ("video/webm", CLIP.to_vec()),
                    // Each image its own bytes (decoders ignore what follows the image).
                    "png" if !path.contains("missing") => ("image/png", [PNG, target.as_bytes()].concat()),
                    _ => ("text/html; charset=utf-8", page.unwrap_or_default()),
                };
                let status = if site.gone.lock().unwrap().contains(&path) { "403 Forbidden" } else if body.is_empty() { "404 Not Found" } else { "200 OK" };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: {}\r\nAccess-Control-Allow-Origin: *\r\nSet-Cookie: sid=SECRET; Path=/; SameSite=None; Secure\r\nConnection: close\r\n\r\n",
                    body.len(),
                    site.cache
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            });
        }
    }

    /// Starts it; returns its port (it answers on 127.0.0.1 and on localhost, two sites to Chrome).
    async fn start(self) -> (u16, tokio::task::JoinHandle<()>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        (port, tokio::spawn(self.serve(l)))
    }
}

async fn eval(chrome: &ChromeProcess, js: &str) -> serde_json::Value {
    let t = chrome.page_targets().await.unwrap().into_iter().find(|t| t.target_type == "page").unwrap();
    let c = CdpClient::connect(&t.web_socket_debugger_url.unwrap()).await.unwrap();
    let v = c.eval_json(None, js, true, Duration::from_secs(10)).await.unwrap();
    c.close();
    v
}

/// A browser showing `url`, loaded to the end, with nothing attached to it.
async fn loaded(url: &str) -> ChromeProcess {
    let chrome = launch_chrome(&ChromeLaunchOpts { viewport_w: 800, viewport_h: 900, initial_url: Some(url.to_string()), ..Default::default() }).await.unwrap();
    eval(&chrome, "(async () => { if (document.readyState !== 'complete') await new Promise(r => addEventListener('load', r)); await document.fonts.ready; await new Promise(r => setTimeout(r, 1200)); return true })()").await;
    chrome
}

fn opts() -> RecordOpts {
    RecordOpts { viewport_w: 800, viewport_h: 900, ..Default::default() }
}

async fn attach(chrome: &ChromeProcess) -> CdpRecorder {
    CdpRecorder::start(RecordOpts { cdp_endpoint: Some(chrome.http_base_url()), ..opts() }).await.expect("attach")
}

async fn stop_after(r: CdpRecorder, ms: u64) -> (DcastArchive, RecordReport) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
    r.stop_with_report().await.expect("stop")
}

fn assets(a: &DcastArchive) -> BTreeSet<(String, u64, String)> {
    a.doc.assets.iter().filter(|(_, m)| !m.mime.contains("dcast-tile")).map(|(h, m)| (m.mime.clone(), m.len, h.clone())).collect()
}

fn end_state(a: &DcastArchive) -> String {
    let end = a.doc.events.last().unwrap().t.max(a.doc.meta.duration_ms);
    let mut frame = reconstruct_at(&a.doc, end).unwrap().to_frame_snapshot();
    // Only for a browser it launched does the recorder know that it draws no scrollbars.
    frame.scrollbars = None;
    serde_json::to_string_pretty(&frame).unwrap()
}

/// The replay's last frame, in the shipped player.
async fn replay_png(a: &DcastArchive) -> image::RgbImage {
    let html = r#"<!doctype html><style>html,body{margin:0}#m{width:800px;height:900px}</style><script src=/p.js></script><div id=m></div><script>
window.ready=(async()=>{window.p=await domcast.createPlayer(document.getElementById('m'),{src:'/r.dcast',fit:'none'});await p.seek(1e9);await document.querySelector('iframe').contentDocument.fonts.ready;await new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)));return true})()</script>"#;
    let routes = HashMap::from([
        ("/".to_string(), ("text/html; charset=utf-8".to_string(), html.as_bytes().to_vec())),
        ("/p.js".to_string(), ("text/javascript; charset=utf-8".to_string(), format!("{MEDIA}\n{PLAYER}").into_bytes())),
        ("/r.dcast".to_string(), ("application/octet-stream".to_string(), a.encode().unwrap())),
    ]);
    let server = EphemeralServer::start(routes).await.unwrap();
    let chrome = launch_chrome(&ChromeLaunchOpts { viewport_w: 800, viewport_h: 900, initial_url: Some(format!("{}/", server.base_url)), ..Default::default() }).await.unwrap();
    let t = chrome.page_targets().await.unwrap().into_iter().find(|t| t.target_type == "page").unwrap();
    let c = CdpClient::connect(&t.web_socket_debugger_url.unwrap()).await.unwrap();
    c.eval_json(None, "(async()=>{while(!window.ready)await new Promise(r=>setTimeout(r,20));return window.ready})()", true, Duration::from_secs(15)).await.unwrap();
    let shot = c.call("Page.captureScreenshot", serde_json::json!({ "format": "png" })).await.unwrap();
    c.close();
    chrome.shutdown().await;
    let png = base64::engine::general_purpose::STANDARD.decode(shot["data"].as_str().unwrap()).unwrap();
    image::load_from_memory(&png).unwrap().into_rgb8()
}

/// Every kind of subresource, from the page's own origin, another origin, and a cross-site iframe.
fn every_kind(port: u16) -> HashMap<String, String> {
    let other = format!("http://localhost:{port}");
    HashMap::from([
        ("/".to_string(), format!(r##"<!doctype html><meta charset=utf-8><link rel=stylesheet href=/s.css>
<style>body{{margin:8px;cursor:url(/cursor.png),auto}}h1,p{{margin:4px}}@font-face{{font-family:Inline;src:url(/f.woff2?inline) format("woff2")}}
@font-face{{font-family:Third;src:url({other}/f.woff2?third) format("woff2")}}@font-face{{font-family:Unused;src:url(/f.woff2?unused)}}
h1{{font-family:Inline,monospace}}.t{{font-family:Third,monospace}}.never{{background:url({other}/never.png)}}</style>
<h1>Inline font fi ffl</h1><p class=l>Linked sheet font</p><p class=t>Third-party font</p>
<div class=bg></div><div class=imp></div><img src=/i.png width=40><img srcset="/set.png 1x" width=40><img src={other}/third.png width=40><img src=/v.svg width=40>
<svg width=40 height=40><use href="/v.svg?use#u"/></svg><img src=/missing.png width=20 height=20><input type=image src=/input.png width=40>
<video src=/clip.webm?v poster=/poster.png width=120 muted preload=auto><track default kind=captions src=/t.vtt></video><video src={other}/clip.webm?third width=120 muted preload=auto></video>
<audio src=/clip.webm?a preload=auto></audio><iframe src={other}/frame.html width=300 height=90></iframe><iframe src=/inner.html width=300 height=90></iframe>"##)),
        ("/s.css".to_string(), "@import url(imp.css);@font-face{font-family:Linked;src:url(f.woff2?linked) format('woff2')}.l{font-family:Linked,monospace}.bg{width:60px;height:30px;background:url(bg.png)}".to_string()),
        ("/imp.css".to_string(), ".imp{width:60px;height:30px;background:url(imp.png)}".to_string()),
        ("/v.svg".to_string(), r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><g id="u"><circle cx="20" cy="20" r="18" fill="teal"/></g></svg>"#.to_string()),
        ("/t.vtt".to_string(), "WEBVTT\n\n00:00.000 --> 00:10.000\ncaption\n".to_string()),
        ("/frame.html".to_string(), "<!doctype html><style>@font-face{font-family:F;src:url(/f.woff2?oopif)}p{font-family:F,monospace}</style><p>Cross-site frame<img src=/oopif.png width=40>".to_string()),
        ("/inner.html".to_string(), "<!doctype html><style>@font-face{font-family:F;src:url(/f.woff2?inner)}p{font-family:F,monospace}</style><p>Same-site frame<img src=/inner.png width=40>".to_string()),
    ])
}

/// The whole contract, with the files cacheable and not (`no-store`: the browser must ask again).
#[tokio::test(flavor = "multi_thread")]
async fn attaching_after_load_records_what_navigating_records() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping: Chrome not found");
        return;
    }
    for cache in ["max-age=600", "no-store"] {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let site = Site { pages: Arc::new(every_kind(port)), cache, ..Default::default() };
        let hits = site.hits.clone();
        let server = tokio::spawn(site.serve(l));
        let url = format!("http://127.0.0.1:{port}/");

        let (nav, nav_report) = stop_after(CdpRecorder::start(RecordOpts { url: Some(url.clone()), ..opts() }).await.unwrap(), 2000).await;
        let chrome = loaded(&url).await;
        hits.lock().unwrap().clear();
        let (late, report) = stop_after(attach(&chrome).await, 1500).await;
        chrome.shutdown().await;
        let asked = hits.lock().unwrap().clone();
        eprintln!("{cache}: after the attach the browser asked for {asked:?}");
        server.abort();

        let fonts = |a: &DcastArchive| a.doc.assets.values().filter(|m| m.mime == "font/woff2").count();
        assert_eq!(fonts(&nav), 1, "{cache}: the navigation packs the font");
        let (a, b) = (assets(&nav), assets(&late));
        assert!(a == b, "{cache}: assets differ\nonly from navigation: {:?}\nonly from attach: {:?}", a.difference(&b).collect::<Vec<_>>(), b.difference(&a).collect::<Vec<_>>());
        let (a, b) = (end_state(&nav), end_state(&late));
        if a != b {
            let diff: Vec<_> = a.lines().zip(b.lines()).filter(|(x, y)| x != y).take(6).collect();
            panic!("{cache}: end states differ: {diff:#?}");
        }
        assert!(a.contains(".imp{"), "{cache}: an imported sheet's rules stay");
        assert_eq!(a.matches("@font-face").count(), 5, "{cache}: every loaded face keeps its rule");
        assert_eq!(nav_report.unresolved, report.unresolved, "{cache}");
        let (a, b) = (replay_png(&nav).await, replay_png(&late).await);
        if let Some(dir) = std::env::var_os("ATTACH_PNG_DIR") {
            let dir = std::path::PathBuf::from(dir);
            a.save(dir.join(format!("{cache}-nav.png"))).unwrap();
            b.save(dir.join(format!("{cache}-attach.png"))).unwrap();
        }
        assert!(a == b, "{cache}: the replays show different pixels");

        // Only what the page had loaded, and no credentials to another origin.
        assert!(asked.iter().all(|h| !h.path.contains("never") && !h.path.contains("unused") && !h.path.contains("missing")), "{asked:?}");
        assert!(asked.iter().all(|h| !h.host.starts_with("localhost") || h.path.ends_with("oopif") || h.cookie.is_none()), "{asked:?}");
        if cache != "no-store" {
            assert!(asked.iter().all(|h| !h.path.contains("woff2")), "cached fonts come from the browser's cache: {asked:?}");
        }
    }
}

/// The agent flow: attach, then drive the page elsewhere. The page left behind keeps its fonts.
#[tokio::test(flavor = "multi_thread")]
async fn the_attached_page_keeps_its_fonts_when_it_navigates_away() {
    if find_chrome_binary().is_err() {
        return;
    }
    let page = |n: &str| format!("<!doctype html><title>{n}</title><style>@font-face{{font-family:F;src:url(/f.woff2?{n})}}p{{font-family:F,monospace}}</style><p>{n}</p><img src=/{n}.png>");
    let site = Site { pages: Arc::new(HashMap::from([("/".to_string(), page("one")), ("/two".to_string(), page("two"))])), cache: "max-age=600", ..Default::default() };
    let (port, server) = site.start().await;
    let chrome = loaded(&format!("http://127.0.0.1:{port}/")).await;
    let r = attach(&chrome).await;
    eval(&chrome, "void (location.href = '/two')").await;
    let (a, report) = stop_after(r, 1500).await;
    chrome.shutdown().await;
    server.abort();
    let kfs: Vec<String> = a.doc.events.iter().filter_map(|e| match &e.payload {
        domcast_format::EventPayload::Kf(k) => Some(serde_json::to_string(&k.frame).unwrap()),
        _ => None,
    }).collect();
    assert!(kfs.len() >= 2 && kfs.iter().all(|k| k.contains("@font-face") && k.contains("dcast://a/")), "{kfs:#?}");
    assert!(report.unresolved.is_empty(), "{:?}", report.unresolved);
}

/// A font still arriving at the attach: its response came before, its end after.
#[tokio::test(flavor = "multi_thread")]
async fn a_font_in_flight_at_the_attach_is_recorded() {
    if find_chrome_binary().is_err() {
        return;
    }
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let page = "<!doctype html><style>@font-face{font-family:F;src:url(/slow.woff2)}p{font-family:F,monospace}</style><p>slow font</p>".to_string();
    let site = Site { pages: Arc::new(HashMap::from([("/".to_string(), page), ("/two".to_string(), "<p>two".to_string())])), cache: "max-age=600", hold: Some(("/slow.woff2".into(), gate.clone())), ..Default::default() };
    let (port, server) = site.start().await;
    let chrome = launch_chrome(&ChromeLaunchOpts { initial_url: Some(format!("http://127.0.0.1:{port}/")), ..Default::default() }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let r = attach(&chrome).await;
    gate.add_permits(10);
    tokio::time::sleep(Duration::from_millis(800)).await;
    eval(&chrome, "void (location.href = '/two')").await;
    let (a, _) = stop_after(r, 1000).await;
    chrome.shutdown().await;
    server.abort();
    assert!(a.doc.assets.values().any(|m| m.mime == "font/woff2"), "{:?}", a.doc.assets);
}

/// What the browser cannot give again is named, with the reason; it never goes missing silently.
#[tokio::test(flavor = "multi_thread")]
async fn a_font_that_cannot_be_had_again_is_reported_lost() {
    if find_chrome_binary().is_err() {
        return;
    }
    let page = "<!doctype html><style>@font-face{font-family:F;src:url(/once.woff2)}@font-face{font-family:G;src:url(/never.woff2)}p{font-family:F,monospace}</style><p>one-time font</p><img src=/missing.png>";
    let site = Site { pages: Arc::new(HashMap::from([("/".to_string(), page.to_string())])), cache: "no-store", ..Default::default() };
    let gone = site.gone.clone();
    let (port, server) = site.start().await;
    let chrome = loaded(&format!("http://127.0.0.1:{port}/")).await;
    gone.lock().unwrap().insert("/once.woff2".into());
    let (_, report) = stop_after(attach(&chrome).await, 800).await;
    chrome.shutdown().await;
    server.abort();
    let lost: Vec<_> = report.lost.iter().map(|l| (l.url.rsplit('/').next().unwrap(), l.reason.as_str())).collect();
    assert_eq!(lost, [("once.woff2", "the server now answers 403")], "only what the page had shown: {report:?}");
}
