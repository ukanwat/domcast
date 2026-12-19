//! End to end in headless Chrome (skipped when Chrome is missing; set `CHROME_NO_SANDBOX=1`
//! inside sandboxes): record a local page with live DOM changes and typing, stream it, watch it
//! in the live player, and check
//! - the viewer's DOM equals the stream's state at the same seq (mid-run), and the hub's head
//!   state and the live page at the end (exact elements, ids, text, input values);
//! - the tee'd file equals the stream, event for event;
//! - takeover: INPUT frames type into the page; controller changes are marks in the file;
//! - sensitive inputs (password, `autocomplete=cc-number`) never leave the machine, neither
//!   their `value` attribute in the HTML nor typed text; nor does redacted text;
//! - latency (page change -> viewer DOM, same machine clock), direct and through an in-process
//!   delay proxy; a side-by-side screenshot of the page and the viewer.
//!
//! Artifacts (report JSON, PNGs) go to `target/stream-e2e/`.

use domcast_cdp::engine::CdpTransport;
use domcast_cdp::{
    CdpClient, CdpRecorder, ChromeLaunchOpts, EphemeralServer, RecordOpts, find_chrome_binary, launch_chrome,
};
use domcast_format::{DcastArchive, DcastEvent, DomNode, EventPayload, FrameSnapshot, VirtualDom};
use domcast_stream::frame::{self, Resume};
use domcast_stream::{LiveStream, StreamOpts};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;

const PLAYER_LIVE_JS: &str = include_str!("../../domcast-cli/assets/player-live.min.js");

const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d,
    0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

const PAGE: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><title>Live page</title><link rel="stylesheet" href="/s.css"></head>
<body>
<h1 id="title">Live page</h1>
<p id="clock">0</p>
<p id="sec">TOPSECRET-123</p>
<ul id="list"></ul>
<div id="imgs"></div>
<input id="name" style="position:absolute;left:20px;top:300px;width:200px;height:30px">
<input id="pw" type="password" value="pw-attr-secret" style="position:absolute;left:20px;top:350px;width:200px;height:30px">
<input id="cc" autocomplete="cc-number" value="4111111111111111" style="position:absolute;left:20px;top:400px;width:200px;height:30px">
<p id="echo" style="position:absolute;left:260px;top:290px">typed: </p>
<script>
let n = 0; window.running = true;
document.getElementById('name').addEventListener('input', e => {
  document.getElementById('echo').textContent = 'typed: ' + e.target.value;
});
const tick = () => {
  if (!window.running) return;
  n++;
  document.getElementById('clock').textContent = String(Date.now());
  if (n % 3 === 0) {
    const li = document.createElement('li');
    li.textContent = 'item ' + n;
    li.className = n % 2 ? 'odd' : 'even';
    const ul = document.getElementById('list');
    ul.appendChild(li);
    if (ul.children.length > 6) ul.firstElementChild.remove();
  }
  setTimeout(tick, 100);
};
setTimeout(tick, 100);
setTimeout(() => {
  const img = new Image(); img.id = 'late'; img.width = 40; img.height = 40; img.src = '/late.png';
  document.getElementById('imgs').appendChild(img);
}, 700);
window.stopAll = () => { window.running = false; };
</script>
</body></html>"#;

const CSS: &str = "body{font-family:sans-serif;margin:0;padding:12px;background:#f1f5f9 url(/bg.png) repeat-x}\
#clock{font:22px monospace;color:#0f172a} li.odd{color:#b91c1c} li.even{color:#1d4ed8}\
#late{background:#22c55e;display:block}";

/// Same normalization in the live page, the viewer's iframe, and (in Rust) a FrameSnapshot:
/// body elements as `<tag#id>`, every text node, and input values (not of password fields).
const NORM_JS: &str = r#"(doc) => {
  const out = [];
  const walk = (n) => {
    if (n.nodeType === 1) {
      const t = n.tagName.toLowerCase();
      if (t === 'script' || t === 'noscript') return;
      out.push('<' + t + (n.id ? '#' + n.id : '') + '>');
      const ac = (n.getAttribute && n.getAttribute('autocomplete')) || '';
      if (t === 'input' && n.type !== 'password' && !/(^|\s)(cc-|current-password|new-password|one-time-code)/i.test(ac)) out.push('[value=' + JSON.stringify(n.value) + ']');
      for (const c of n.childNodes) walk(c);
      out.push('</' + t + '>');
    } else if (n.nodeType === 3) {
      out.push(JSON.stringify(n.data));
    }
  };
  walk(doc.body);
  return out.join('');
}"#;

fn norm_frame(f: &FrameSnapshot) -> String {
    let values: HashMap<u32, String> = f.inputs.iter().filter_map(|i| Some((i.id, i.val.clone()?))).collect();
    fn find_body(n: &DomNode) -> Option<&DomNode> {
        match n {
            DomNode::Element { tag, children, .. } => {
                if tag.eq_ignore_ascii_case("body") {
                    Some(n)
                } else {
                    children.iter().find_map(find_body)
                }
            }
            _ => None,
        }
    }
    fn walk(n: &DomNode, values: &HashMap<u32, String>, out: &mut String) {
        match n {
            DomNode::Element { id, tag, attrs, children, .. } => {
                let t = tag.to_ascii_lowercase();
                if t == "script" || t == "noscript" {
                    return;
                }
                out.push('<');
                out.push_str(&t);
                if let Some(i) = attrs.get("id").filter(|i| !i.is_empty()) {
                    out.push('#');
                    out.push_str(i);
                }
                out.push('>');
                let sensitive = domcast_stream::publish::is_sensitive_input(
                    attrs.get("type").map(|s| s.as_str()).unwrap_or(""),
                    attrs.get("autocomplete").map(|s| s.as_str()).unwrap_or(""),
                );
                if t == "input" && !sensitive {
                    let v = values.get(id).cloned().or_else(|| attrs.get("value").cloned()).unwrap_or_default();
                    out.push_str(&format!("[value={}]", serde_json::to_string(&v).unwrap()));
                }
                for c in children {
                    walk(c, values, out);
                }
                out.push_str(&format!("</{t}>"));
            }
            DomNode::Text { text, .. } => out.push_str(&serde_json::to_string(text).unwrap()),
            _ => {}
        }
    }
    let mut out = String::new();
    if let Some(b) = find_body(&f.tree) {
        walk(b, &values, &mut out);
    }
    out
}

fn viewer_html() -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>viewer</title></head>
<body style="margin:0;background:#1f2937">
<div id="v" style="width:800px;height:500px;position:relative"></div>
<script src="/player-live.min.js"></script>
<script>
const NORM = {NORM_JS};
window.lat = [];
const ws = decodeURIComponent(location.hash.slice(1));
domcast.createLivePlayer(document.getElementById('v'), {{ src: ws }}).then((p) => {{
  window.p = p;
  const f = document.querySelector('#v iframe');
  const seen = () => {{
    const c = f.contentDocument && f.contentDocument.getElementById('clock');
    const v = c ? Number(c.textContent) : 0;
    if (v > 1e12 && v !== window.lastClock) {{ window.lastClock = v; window.lat.push(Date.now() - v); }}
  }};
  new MutationObserver(seen).observe(f.contentDocument, {{ subtree: true, childList: true, characterData: true }});
  window.ready = true;
}}).catch((e) => {{ window.err = String(e); }});
window.snap = () => JSON.stringify({{ seq: p.lastSeq(), dom: NORM(document.querySelector('#v iframe').contentDocument) }});
</script></body></html>"#
    )
}

/// The `<domcast-player src="ws://...">` element.
fn element_viewer_html() -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>element viewer</title></head>
<body style="margin:0">
<domcast-player id="e" controls style="display:flex;width:800px;height:560px"></domcast-player>
<script src="/player-live.min.js"></script>
<script>
const NORM = {NORM_JS};
const el = document.getElementById('e');
el.addEventListener('load', () => {{ window.p = el.player; window.ready = true; }});
el.addEventListener('error', (e) => {{ window.err = String(e.detail); }});
el.setAttribute('src', decodeURIComponent(location.hash.slice(1)));
window.snap = () => JSON.stringify({{ seq: p.lastSeq(), dom: NORM(el.shadowRoot.querySelector('iframe').contentDocument) }});
window.bar = () => ({{ time: el.shadowRoot.querySelector('.time').textContent, scrub: el.shadowRoot.querySelector('.scrub').value,
  max: el.shadowRoot.querySelector('.scrub').max, live: el.shadowRoot.querySelector('.live').getAttribute('aria-pressed'),
  liveHidden: el.shadowRoot.querySelector('.live').hidden }});
</script></body></html>"#
    )
}

fn site() -> HashMap<String, (String, Vec<u8>)> {
    let mut r = HashMap::new();
    r.insert("/".into(), ("text/html; charset=utf-8".into(), PAGE.as_bytes().to_vec()));
    r.insert("/s.css".into(), ("text/css".into(), CSS.as_bytes().to_vec()));
    r.insert("/bg.png".into(), ("image/png".into(), PNG_1X1.to_vec()));
    let mut late = PNG_1X1.to_vec();
    late.extend_from_slice(b"late"); // different bytes, different hash
    r.insert("/late.png".into(), ("image/png".into(), late));
    r.insert("/viewer".into(), ("text/html; charset=utf-8".into(), viewer_html().into_bytes()));
    r.insert("/viewer-el".into(), ("text/html; charset=utf-8".into(), element_viewer_html().into_bytes()));
    r.insert("/player-live.min.js".into(), ("application/javascript".into(), PLAYER_LIVE_JS.as_bytes().to_vec()));
    r
}

/// TCP proxy adding `delay` to every chunk in both directions (simulated distance).
async fn delay_proxy(target: SocketAddr, delay: Duration) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((inbound, _)) = listener.accept().await {
            let Ok(outbound) = tokio::net::TcpStream::connect(target).await else { continue };
            let _ = inbound.set_nodelay(true);
            let _ = outbound.set_nodelay(true);
            let (ri, wi) = inbound.into_split();
            let (ro, wo) = outbound.into_split();
            tokio::spawn(pump(ri, wo, delay));
            tokio::spawn(pump(ro, wi, delay));
        }
    });
    addr
}

async fn pump(mut r: tokio::net::tcp::OwnedReadHalf, mut w: tokio::net::tcp::OwnedWriteHalf, delay: Duration) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(tokio::time::Instant, Vec<u8>)>();
    tokio::spawn(async move {
        while let Some((at, buf)) = rx.recv().await {
            tokio::time::sleep_until(at).await;
            if w.write_all(&buf).await.is_err() {
                break;
            }
        }
    });
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match r.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let _ = tx.send((tokio::time::Instant::now() + delay, buf[..n].to_vec()));
            }
        }
    }
}

type Frames = Arc<Mutex<Vec<(u8, u32, Vec<DcastEvent>)>>>;

/// Assets received by raw clients, by hash (content-addressed: shared by all of them).
static ASSETS: std::sync::LazyLock<Mutex<std::collections::HashMap<String, Vec<u8>>>> = std::sync::LazyLock::new(Default::default);

/// Events as a reader applies them: stylesheet text references resolved (SCHEMA.md §3.1).
fn resolved(evs: &[DcastEvent]) -> Vec<DcastEvent> {
    let assets = ASSETS.lock().unwrap();
    let mut out = evs.to_vec();
    let mut texts = domcast_format::SheetTexts::default();
    for e in &mut out {
        texts.visit_event(e, &mut |v: &mut String| {
            if let Some(text) = domcast_format::sheet_text_ref(v).and_then(|h| assets.get(h)) {
                *v = String::from_utf8(text.clone()).unwrap();
            }
        });
    }
    out
}

/// A raw stream client from the very start: every frame, decoded.
async fn raw_client(url: String) -> (Frames, tokio::task::JoinHandle<()>) {
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    ws.send(Message::Binary(frame::encode_json(frame::RESUME, 0, &Resume::default()).into()))
        .await
        .unwrap();
    let frames: Frames = Arc::new(Mutex::new(Vec::new()));
    let f = frames.clone();
    let task = tokio::spawn(async move {
        while let Some(Ok(m)) = ws.next().await {
            let Message::Binary(b) = m else { continue };
            let (ty, seq, p) = frame::decode(&b).unwrap();
            match ty {
                frame::KF => f.lock().unwrap().push((ty, seq, vec![frame::decode_json(p).unwrap()])),
                frame::EVENTS => f.lock().unwrap().push((ty, seq, frame::decode_json(p).unwrap())),
                frame::END => {
                    f.lock().unwrap().push((ty, seq, Vec::new()));
                    break;
                }
                frame::ASSET => {
                    let (h, data) = frame::decode_asset(p).unwrap();
                    let mut assets = ASSETS.lock().unwrap();
                    let buf = assets.entry(format!("part:{}", h.hash)).or_insert_with(|| vec![0; h.total]);
                    buf[h.off..h.off + data.len()].copy_from_slice(data);
                    if h.off + data.len() == h.total {
                        let mut whole = assets.remove(&format!("part:{}", h.hash)).unwrap();
                        if h.enc.as_deref() == Some("gzip") {
                            let mut raw = Vec::new();
                            std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&whole[..]), &mut raw).unwrap();
                            whole = raw;
                        }
                        assets.insert(h.hash.clone(), whole);
                    }
                }
                _ => {}
            }
        }
    });
    (frames, task)
}

/// The state after applying every frame with seq <= `seq`.
fn state_at(frames: &Frames, seq: u32) -> FrameSnapshot {
    let mut vd: Option<VirtualDom> = None;
    let evs: Vec<DcastEvent> = frames.lock().unwrap().iter().filter(|f| f.1 <= seq && f.0 != frame::END).flat_map(|f| f.2.clone()).collect();
    {
        for e in &resolved(&evs) {
            match (&mut vd, &e.payload) {
                (None, EventPayload::Kf(k)) => vd = Some(VirtualDom::from_frame(k.epoch, &k.frame)),
                (Some(v), _) => v.apply_event(e),
                _ => {}
            }
        }
    }
    vd.expect("a keyframe").to_frame_snapshot()
}

async fn eval(c: &CdpClient, expr: &str) -> Value {
    let r = c
        .call("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true, "awaitPromise": true }))
        .await
        .unwrap();
    r.pointer("/result/value").cloned().unwrap_or(Value::Null)
}

async fn eval_page<T: CdpTransport>(t: &T, expr: &str) -> Value {
    let r = t
        .send(None, "Runtime.evaluate", json!({ "expression": expr, "returnByValue": true, "awaitPromise": true }))
        .await
        .unwrap();
    r.pointer("/result/value").cloned().unwrap_or(Value::Null)
}

async fn wait_for(c: &CdpClient, expr: &str, max: Duration) -> bool {
    let end = Instant::now() + max;
    while Instant::now() < end {
        if eval(c, expr).await == json!(true) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

fn pct(xs: &[f64], q: f64) -> f64 {
    let mut s = xs.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if s.is_empty() { 0.0 } else { s[((q * s.len() as f64) as usize).min(s.len() - 1)] }
}

fn artifacts() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/stream-e2e");
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn screenshot<F: std::future::Future<Output = Value>>(shot: F) -> image::RgbaImage {
    use base64::Engine;
    let v = shot.await;
    let b = base64::engine::general_purpose::STANDARD.decode(v["data"].as_str().unwrap()).unwrap();
    image::load_from_memory(&b).unwrap().to_rgba8()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_stream_end_to_end() {
    if find_chrome_binary().is_err() {
        eprintln!("skipping live stream e2e: Chrome binary not found");
        return;
    }
    let site = EphemeralServer::start(site()).await.unwrap();

    let mut opts = StreamOpts::new("127.0.0.1:0".parse().unwrap());
    opts.server.token = Some("view-tok".into());
    opts.server.control_token = Some("ctl-tok".into());
    opts.publish.redact = Some(serde_json::from_value(json!({ "ops": [{ "op": "redact", "match": "TOPSECRET" }] })).unwrap());
    let (live, tap) = LiveStream::new(opts).await.unwrap();
    let addr = live.local_addr();

    // Wrong token is refused.
    assert!(tokio_tungstenite::connect_async(format!("ws://{addr}/?t=nope")).await.is_err());
    let (frames, raw_task) = raw_client(format!("ws://{addr}/?t=view-tok")).await;

    let recorder = CdpRecorder::start_with_tap(
        RecordOpts {
            url: Some(format!("{}/", site.base_url)),
            viewport_w: 800,
            viewport_h: 500,
            ..Default::default()
        },
        Some(Box::new(tap)),
    )
    .await
    .unwrap();
    let session = recorder.session();
    live.set_control(session.clone());

    // Viewers: one direct (with the control token, it will take over), one through a 50 ms
    // each-way delay proxy.
    let viewer_chrome = launch_chrome(&ChromeLaunchOpts {
        viewport_w: 820,
        viewport_h: 520,
        initial_url: Some("about:blank".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    let direct_ws = format!("ws://{addr}/?t=ctl-tok");
    let proxy = delay_proxy(addr, Duration::from_millis(50)).await;
    let delayed_ws = format!("ws://{proxy}/?t=view-tok");
    let mut viewers = Vec::new();
    let element_ws = format!("ws://{addr}/?t=view-tok");
    // The element viewer joins late (after the mid-run checks).
    for (path, ws) in [("viewer", &direct_ws), ("viewer", &delayed_ws), ("viewer-el", &element_ws)] {
        if path == "viewer-el" {
            continue;
        }
        let page = viewer_chrome
            .new_page(&format!("{}/{path}#{}", site.base_url, urlencode(ws)))
            .await
            .unwrap();
        let c = CdpClient::connect(page.web_socket_debugger_url.as_deref().unwrap()).await.unwrap();
        c.call("Runtime.enable", json!({})).await.unwrap();
        c.call(
            "Emulation.setDeviceMetricsOverride",
            json!({ "width": 820, "height": 520, "deviceScaleFactor": 1, "mobile": false }),
        )
        .await
        .unwrap();
        viewers.push(c);
    }
    for v in &viewers {
        assert!(wait_for(v, "window.ready === true", Duration::from_secs(15)).await, "viewer err: {}", eval(v, "window.err").await);
    }

    // Mid-run: the viewer's DOM equals the stream's state at the viewer's seq.
    let mut mid = Vec::new();
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(700)).await;
        let s: Value = serde_json::from_str(eval(&viewers[0], "window.snap()").await.as_str().unwrap()).unwrap();
        let seq = s["seq"].as_u64().unwrap() as u32;
        let end = Instant::now() + Duration::from_secs(5);
        while frames.lock().unwrap().last().map(|f| f.1).unwrap_or(0) < seq && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let expected = norm_frame(&state_at(&frames, seq));
        assert_eq!(s["dom"].as_str().unwrap(), expected, "viewer DOM at seq {seq} differs from the stream state");
        mid.push(seq);
    }

    // Late join through `<domcast-player src="ws://...">`.
    let page = viewer_chrome
        .new_page(&format!("{}/viewer-el#{}", site.base_url, urlencode(&element_ws)))
        .await
        .unwrap();
    let c = CdpClient::connect(page.web_socket_debugger_url.as_deref().unwrap()).await.unwrap();
    c.call("Runtime.enable", json!({})).await.unwrap();
    viewers.push(c);
    let (direct, delayed, element) = (&viewers[0], &viewers[1], &viewers[2]);
    assert!(wait_for(element, "window.ready === true", Duration::from_secs(15)).await, "element err: {}", eval(element, "window.err").await);

    // Takeover: grant control, type through INPUT frames.
    assert_eq!(eval(direct, "p.canControl()").await, json!(true));
    assert_eq!(eval(delayed, "p.canControl()").await, json!(false));
    eval(delayed, "p.requestControl()").await;
    eval(direct, "p.requestControl()").await;
    assert!(wait_for(direct, "p.hasControl()", Duration::from_secs(5)).await, "control granted");
    assert_eq!(eval(delayed, "p.hasControl()").await, json!(false));
    let typed = eval(
        direct,
        r#"(() => {
          const ok = [p.sendInput([{k:'mouse',t:'mousePressed',x:120,y:315,button:'left',buttons:1,clicks:1},
                                   {k:'mouse',t:'mouseReleased',x:120,y:315,button:'left',buttons:0,clicks:1}])];
          for (const ch of 'hello') ok.push(p.sendInput([
            {k:'key',t:'keyDown',key:ch,code:'Key'+ch.toUpperCase(),text:ch,vk:ch.toUpperCase().charCodeAt(0)},
            {k:'key',t:'keyUp',key:ch,code:'Key'+ch.toUpperCase(),vk:ch.toUpperCase().charCodeAt(0)}]));
          ok.push(p.sendInput([{k:'mouse',t:'mousePressed',x:120,y:365,button:'left',buttons:1,clicks:1},
                               {k:'mouse',t:'mouseReleased',x:120,y:365,button:'left',buttons:0,clicks:1},
                               {k:'key',t:'rawKeyDown',key:'End',code:'End',vk:35},
                               {k:'text',text:'s3cret'}]));
          ok.push(p.sendInput([{k:'mouse',t:'mousePressed',x:120,y:415,button:'left',buttons:1,clicks:1},
                               {k:'mouse',t:'mouseReleased',x:120,y:415,button:'left',buttons:0,clicks:1},
                               {k:'key',t:'rawKeyDown',key:'End',code:'End',vk:35},
                               {k:'text',text:'4242424242424242'}]));
          return ok.every(Boolean);
        })()"#,
    )
    .await;
    assert_eq!(typed, json!(true));
    let t = session.transport();
    let end = Instant::now() + Duration::from_secs(5);
    while !eval_page(t, "document.getElementById('cc').value.endsWith('4242424242424242')").await.as_bool().unwrap_or(false)
        && Instant::now() < end
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(eval_page(t, "document.getElementById('name').value").await, json!("hello"), "INPUT typed into the page");
    assert_eq!(eval_page(t, "document.getElementById('echo').textContent").await, json!("typed: hello"));
    assert_eq!(eval_page(t, "document.getElementById('pw').value").await, json!("pw-attr-secrets3cret"));
    assert_eq!(eval_page(t, "document.getElementById('cc').value").await, json!("41111111111111114242424242424242"));
    eval(direct, "p.releaseControl()").await;
    assert!(wait_for(direct, "!p.hasControl()", Duration::from_secs(5)).await);

    // Let the page settle, then compare the end state three ways at one seq.
    tokio::time::sleep(Duration::from_millis(600)).await;
    eval_page(t, "window.stopAll()").await;
    let mut last = (u32::MAX, Instant::now());
    loop {
        let s = live.stats().seq;
        if s != last.0 {
            last = (s, Instant::now());
        } else if last.1.elapsed() > Duration::from_millis(1200) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (head_seq, head_state) = live.hub.lock().unwrap().head();
    let mut report = json!({ "head_seq": head_seq, "mid_run_seqs": mid });
    let head_dom = norm_frame(&head_state.unwrap());
    for v in &viewers {
        assert!(wait_for(v, &format!("p.lastSeq() === {head_seq}"), Duration::from_secs(5)).await);
        let s: Value = serde_json::from_str(eval(v, "window.snap()").await.as_str().unwrap()).unwrap();
        assert_eq!(s["dom"].as_str().unwrap(), head_dom, "viewer vs recorder state at seq {head_seq}");
    }
    // The element's bar follows the head and shows the Live button pressed.
    let bar = eval(element, "window.bar()").await;
    assert_eq!(bar["liveHidden"], json!(false), "{bar}");
    assert_eq!(bar["live"], json!("true"), "{bar}");
    let (sv, mv): (f64, f64) = (bar["scrub"].as_str().unwrap().parse().unwrap(), bar["max"].as_str().unwrap().parse().unwrap());
    assert!(mv - sv < 10.0 && mv > 1000.0, "scrub at the head (step 10): {bar}");
    report["element_bar"] = bar;
    let page_dom = eval_page(t, &format!("({NORM_JS})(document)")).await;
    let page_dom = page_dom.as_str().unwrap().replace("TOPSECRET", "[REDACTED]");
    assert_eq!(page_dom, head_dom, "stream state vs the live page");
    assert!(head_dom.contains("typed: hello") && head_dom.contains("item "), "{head_dom}");

    // Latency: page change -> viewer DOM (same machine clock); and the player's own estimate.
    for (name, v) in [("direct", direct), ("delay_50ms_each_way", delayed)] {
        let lat: Vec<f64> = serde_json::from_value(eval(v, "window.lat").await).unwrap();
        let stats = eval(v, "p.liveStats()").await;
        eprintln!(
            "{name}: glass-to-glass p50 {:.1} ms p95 {:.1} ms (n={}); liveStats {}",
            pct(&lat, 0.5),
            pct(&lat, 0.95),
            lat.len(),
            stats
        );
        report[name] = json!({ "page_to_viewer_ms": { "p50": pct(&lat, 0.5), "p95": pct(&lat, 0.95), "n": lat.len() }, "liveStats": stats });
    }

    // Side by side: the live page and the viewer.
    let page_png = screenshot(async { t.send(None, "Page.captureScreenshot", json!({ "format": "png" })).await.unwrap() }).await;
    let viewer_png = screenshot(async {
        direct
            .call("Page.captureScreenshot", json!({ "format": "png", "clip": { "x": 0, "y": 0, "width": 800, "height": 500, "scale": 1 } }))
            .await
            .unwrap()
    })
    .await;
    let (w, h) = (page_png.width() + 10 + viewer_png.width(), page_png.height().max(viewer_png.height()));
    let mut side = image::RgbaImage::from_pixel(w, h, image::Rgba([255, 0, 255, 255]));
    image::imageops::overlay(&mut side, &page_png, 0, 0);
    image::imageops::overlay(&mut side, &viewer_png, (page_png.width() + 10) as i64, 0);
    let png_path = artifacts().join("side-by-side.png");
    side.save(&png_path).unwrap();
    eprintln!("side-by-side screenshot: {}", png_path.display());

    // Stop: the tee'd file equals the stream.
    let (archive, rep) = recorder.stop_with_report().await.unwrap();
    live.drain(Duration::from_secs(3)).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), raw_task).await;
    let file = DcastArchive::decode(&archive.encode().unwrap()).unwrap();
    let streamed: Vec<DcastEvent> = frames
        .lock()
        .unwrap()
        .iter()
        .filter(|f| f.0 != frame::END)
        .flat_map(|f| f.2.clone())
        .collect();
    let streamed = resolved(&streamed);
    assert_eq!(frames.lock().unwrap().last().map(|f| f.0), Some(frame::END), "END received");
    let seqs: Vec<u32> = frames.lock().unwrap().iter().filter(|f| f.0 != frame::END).map(|f| f.1).collect();
    assert_eq!(seqs, (1..=seqs.len() as u32).collect::<Vec<_>>(), "every seq, in order, from the start");
    // The stream is the file's state sequence. Every file event is streamed, in order, except
    // a refresh keyframe of the document connected viewers already show: that one is sent as
    // the events that reproduce it exactly. Both end in the same state.
    let replay = |evs: &[DcastEvent]| {
        let mut vd: Option<VirtualDom> = None;
        for e in evs {
            let new_doc = matches!(&e.payload, EventPayload::Kf(k) if vd.as_ref().is_none_or(|v| v.epoch != k.epoch));
            match (&mut vd, &e.payload) {
                (_, EventPayload::Kf(k)) if new_doc => vd = Some(VirtualDom::from_frame(k.epoch, &k.frame)),
                (Some(v), _) => v.apply_event(e),
                (None, _) => {}
            }
        }
        vd.map(|v| v.to_frame_snapshot())
    };
    assert_eq!(replay(&file.doc.events), replay(&streamed), "file and stream end in the same state");
    let mut epoch = None;
    let mut at = 0usize;
    let mut refreshes = 0;
    for (i, e) in file.doc.events.iter().enumerate() {
        if let EventPayload::Kf(k) = &e.payload {
            let same_doc = epoch == Some(k.epoch);
            epoch = Some(k.epoch);
            if same_doc {
                refreshes += 1;
                continue;
            }
        }
        let want = serde_json::to_value(e).unwrap();
        let found = streamed[at..].iter().position(|b| serde_json::to_value(b).unwrap() == want);
        assert!(found.is_some(), "file event {i} not streamed in order: {want}");
        at += found.unwrap() + 1;
    }
    report["refresh_keyframes_as_diffs"] = json!(refreshes);
    assert!(rep.self_check.as_ref().is_some_and(|c| c.ok), "self-check: {:?}", rep.self_check);
    // Every asset a streamed event references is in the file.
    let text = serde_json::to_string(&streamed).unwrap();
    for h in frame::referenced_assets(&text, &streamed) {
        assert!(file.doc.assets.contains_key(&h), "asset {h} missing from the file");
    }
    // The image inserted after load is packed (directly or through a fix-up) in the stream state.
    let late_src = {
        fn find(n: &DomNode) -> Option<String> {
            match n {
                DomNode::Element { attrs, children, .. } => {
                    if attrs.get("id").map(|s| s.as_str()) == Some("late") {
                        return attrs.get("src").cloned();
                    }
                    children.iter().find_map(find)
                }
                _ => None,
            }
        }
        find(&state_at(&frames, u32::MAX).tree).unwrap_or_default()
    };
    assert!(late_src.starts_with("dcast://a/"), "late image src {late_src:?}");
    let fixups = streamed
        .iter()
        .filter(|e| matches!(&e.payload, EventPayload::Mut(m) if m.add.is_empty() && m.attr.iter().any(|a| a.2.as_deref().is_some_and(|v| v.contains("dcast://a/")))))
        .count();
    report["late_asset_fixups"] = json!(fixups);
    // Never on the wire or in the file: the typed password, the redacted text.
    let file_json = serde_json::to_string(&file.doc).unwrap();
    for secret in ["s3cret", "pw-attr-secret", "4111111111111111", "4242424242424242", "TOPSECRET"] {
        assert!(!text.contains(secret) && !file_json.contains(secret), "{secret} leaked");
    }
    // Controller changes are part of the recording.
    let marks: Vec<String> = file
        .doc
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::Mark(m) if m.name == "control" => m.label.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(marks.len(), 2, "{marks:?}");
    report["file_events"] = json!(file.doc.events.len());
    report["stream"] = serde_json::to_value(live.stats()).unwrap();
    report["control_marks"] = json!(marks);
    std::fs::write(artifacts().join("report.json"), serde_json::to_string_pretty(&report).unwrap()).unwrap();
    eprintln!("report: {}", serde_json::to_string_pretty(&report).unwrap());
    viewer_chrome.shutdown().await;
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}
