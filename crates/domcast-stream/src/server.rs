//! The WebSocket endpoint: token auth, one writer and one reader per viewer, PING every second.
//!
//! Access control: every connection needs a token (the viewer token, or the control token,
//! which also allows watching); there is no open mode, on loopback or anywhere. Browsers let any
//! page open a WebSocket to any host, and only the server can tell who asked, so a browser's
//! upgrade must also come from the server's own host (`Origin` host equal to the `Host` it
//! connected to; ports may differ, as `play` and `live` serve their viewer pages on their own
//! ports) or from an origin the person allowed. Clients that send no `Origin` (the CLI, Node,
//! Rust) are not browsers driven by a third-party page.

use crate::control::{Input, Nav, PageControl, viewport_size};
use crate::frame::{self, Have, Resume};
use crate::hub::{ControlChange, Hub, wall_ms};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Bytes, Message};

#[derive(Debug, Clone)]
pub struct ServerOpts {
    pub addr: SocketAddr,
    /// Viewer token, always required (see [`random_token`]).
    pub token: String,
    /// Control-scope token (also allows watching); it must differ from the viewer token.
    /// Without one, takeover is off.
    pub control_token: Option<String>,
    /// Browser origins allowed besides the server's own host (exact `scheme://host[:port]`).
    pub allow_origins: Vec<String>,
    pub ping_every: Duration,
    /// How long to wait for the viewer's opening `RESUME`/`HAVE` before sending the state.
    pub join_wait: Duration,
}

impl ServerOpts {
    pub fn new(addr: SocketAddr, token: String) -> Self {
        Self {
            addr,
            token,
            control_token: None,
            allow_origins: Vec::new(),
            ping_every: Duration::from_secs(1),
            join_wait: Duration::from_secs(1),
        }
    }
}

pub type SharedControl = Arc<OnceLock<Arc<dyn PageControl>>>;

pub struct StreamServer {
    pub local_addr: SocketAddr,
    task: JoinHandle<()>,
}

impl StreamServer {
    pub async fn bind(opts: ServerOpts, hub: Arc<Mutex<Hub>>, control: SharedControl) -> std::io::Result<Self> {
        let invalid = |m: &str| Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, m.to_string()));
        if opts.token.is_empty() || opts.control_token.as_ref().is_some_and(|c| c.is_empty()) {
            return invalid("stream tokens must not be empty");
        }
        if opts.control_token.as_ref() == Some(&opts.token) {
            return invalid("the control token must differ from the viewer token");
        }
        let listener = TcpListener::bind(opts.addr).await?;
        let local_addr = listener.local_addr()?;
        let opts = Arc::new(opts);
        let task = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let _ = tcp.set_nodelay(true);
                tokio::spawn(handle(tcp, opts.clone(), hub.clone(), control.clone()));
            }
        });
        Ok(Self { local_addr, task })
    }
}

impl Drop for StreamServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A fresh 128-bit token from the OS CSPRNG (hex). Fails when the OS has no randomness to give:
/// a guessable token would be no access control at all.
pub fn random_token() -> std::io::Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| std::io::Error::other(format!("no OS randomness for a stream token: {e}")))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn eq_ct(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// `Some(can_control)` if the offered credentials allow watching.
fn authorize(opts: &ServerOpts, offered: &[String]) -> Option<bool> {
    let has = |t: &str| offered.iter().any(|o| eq_ct(o, t));
    if opts.control_token.as_deref().is_some_and(has) {
        Some(true)
    } else if has(&opts.token) {
        Some(false)
    } else {
        None
    }
}

/// The host of a `Host` header or of an origin's authority, without port or userinfo.
fn host_only(authority: &str) -> String {
    let a = authority.rsplit('@').next().unwrap_or("");
    let h = if let Some(rest) = a.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        a.split(':').next().unwrap_or("")
    };
    h.to_ascii_lowercase()
}

/// Whether a browser upgrade with this `Origin` may connect (see the module docs).
fn origin_allowed(opts: &ServerOpts, origin: Option<&str>, host: Option<&str>) -> bool {
    let Some(origin) = origin.map(|o| o.trim().trim_end_matches('/')) else { return true };
    if opts.allow_origins.iter().any(|a| a.trim().trim_end_matches('/').eq_ignore_ascii_case(origin)) {
        return true;
    }
    let Some((scheme, authority)) = origin.split_once("://") else { return false };
    let own = host.map(host_only).filter(|h| !h.is_empty());
    matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") && own.is_some_and(|h| host_only(authority) == h)
}

fn query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| percent_decode(v))
    })
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match (b[i], hex) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
                continue;
            }
            (b'+', _) => out.push(b' '),
            (c, _) => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn handle(tcp: TcpStream, opts: Arc<ServerOpts>, hub: Arc<Mutex<Hub>>, control: SharedControl) {
    let mut scope = None;
    let callback = |req: &Request, mut resp: Response| -> Result<Response, ErrorResponse> {
        let header = |name: &str| req.headers().get(name).and_then(|v| v.to_str().ok());
        if !origin_allowed(&opts, header("origin"), header("host")) {
            let mut r = ErrorResponse::new(Some("domcast stream: this page's origin may not connect (see --allow-origin)\n".into()));
            *r.status_mut() = StatusCode::FORBIDDEN;
            return Err(r);
        }
        // Token: `?t=`/`?token=`, a `Sec-WebSocket-Protocol` entry, or `Authorization: Bearer`.
        let mut offered = Vec::new();
        if let Some(q) = req.uri().query() {
            offered.extend(query_param(q, "t"));
            offered.extend(query_param(q, "token"));
        }
        let protocols: Vec<String> = req
            .headers()
            .get_all("sec-websocket-protocol")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(',').map(|p| p.trim().to_string()))
            .filter(|p| !p.is_empty())
            .collect();
        offered.extend(protocols.iter().cloned());
        if let Some(auth) = req.headers().get("authorization").and_then(|v| v.to_str().ok())
            && let Some(t) = auth.strip_prefix("Bearer ")
        {
            offered.push(t.trim().to_string());
        }
        match authorize(&opts, &offered) {
            Some(can_control) => {
                scope = Some(can_control);
                // Browsers require one of their offered subprotocols echoed back.
                if let Some(p) = protocols.iter().find(|p| p.as_str() == "domcast").or(protocols.first())
                    && let Ok(v) = HeaderValue::from_str(p)
                {
                    resp.headers_mut().insert("sec-websocket-protocol", v);
                }
                Ok(resp)
            }
            None => {
                let mut r = ErrorResponse::new(Some("domcast stream: missing or wrong token\n".into()));
                *r.status_mut() = StatusCode::UNAUTHORIZED;
                Err(r)
            }
        }
    };
    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = Some(16 << 20);
    let Ok(ws) = tokio_tungstenite::accept_hdr_async_with_config(tcp, callback, Some(cfg)).await else {
        return;
    };
    let can_control = scope.unwrap_or(false);
    let (mut tx, mut rx) = ws.split();
    let client = hub.lock().unwrap().connect(can_control);

    let writer_client = client.clone();
    let writer_hub = hub.clone();
    let writer = tokio::spawn(async move {
        while let Some(b) = writer_client.next(&writer_hub).await {
            let ack = (crate::trace_on() && b.first() == Some(&frame::ACK)).then(|| frame::decode(&b).ok().and_then(|(_, _, p)| frame::decode_json::<Value>(p).ok())).flatten();
            if tx.send(Message::Binary(b)).await.is_err() {
                break;
            }
            if let Some(a) = ack {
                crate::trace(json!({ "ev": "ackw", "t": wall_ms(), "client": writer_client.id, "s": a["s"], "q": writer_client.queue_state() }));
            }
        }
        let _ = tx.close().await;
    });
    let ping_client = client.clone();
    let ping_hub = hub.clone();
    let every = opts.ping_every;
    let ping_control = control.clone();
    let pinger = tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        let mut n = 0u64;
        loop {
            tick.tick().await;
            n += 1;
            if crate::trace_on() && n.is_multiple_of(2) && let Some(ctl) = ping_control.get() {
                let budget = ping_hub.lock().unwrap().media_budget().load(std::sync::atomic::Ordering::Relaxed);
                crate::trace(json!({ "ev": "engine", "t": wall_ms(), "state": ctl.engine_state().await, "q": ping_client.queue_state(), "budget": budget }));
            }
            let t0 = {
                let hub = ping_hub.lock().unwrap();
                hub.update_media_budget();
                hub.t0()
            };
            ping_client.push_urgent(frame::encode_json(frame::PING, 0, &json!({ "serverTime": wall_ms(), "t0": t0 })));
        }
    });

    // Input dispatch. Everything queued is dispatched together (never a backlog). Input whose
    // effect a viewer predicts (keys that type or delete, text, wheel) goes with state reads
    // paused, so each read is wholly before or after it (a read in between would show the
    // effect while it is still predicted: typed twice); the page then gets to react (frame,
    // tasks, frame) before reads resume, and the first read after that acks the batch's last
    // seq. Input with no prediction (pointer, key-up) never waits behind a read.
    let (input_tx, mut input_rx) = tokio::sync::mpsc::unbounded_channel::<(Option<u64>, Vec<Input>, f64)>();
    let disp_hub = hub.clone();
    let disp_control = control.clone();
    let disp_client = client.clone();
    let dispatcher = tokio::spawn(async move {
        while let Some(first) = input_rx.recv().await {
            let mut batch = vec![first];
            while let Ok(more) = input_rx.try_recv() {
                batch.push(more);
            }
            let Some(ctl) = disp_control.get() else { continue };
            let t_start = wall_ms();
            crate::trace(json!({ "ev": "batch", "t": t_start, "client": disp_client.id, "n": batch.len() }));
            // Inputs whose effect a viewer predicts wait for the page's reaction; moves, clicks
            // and key-ups do not.
            let predicted = |input: &Input| match input {
                Input::Key { t, .. } => t != "keyUp",
                Input::Text { .. } | Input::Wheel { .. } | Input::Scroll { .. } => true,
                Input::Mouse { .. } | Input::Choice { .. } | Input::Value { .. } | Input::Dialog { .. } => false,
            };
            let react = batch.iter().any(|(_, inputs, _)| inputs.iter().any(predicted));
            if react {
                ctl.pause_reads().await;
            }
            let t_paused = wall_ms();
            let mut last = None;
            for (seq, inputs, recv) in batch {
                for input in inputs {
                    if let Input::Choice { id, i, v, label } = &input {
                        crate::control::choose(ctl.as_ref(), *id, *i, v, label).await;
                        continue;
                    }
                    if let Input::Scroll { id, x, y } = &input {
                        crate::control::scroll_to(ctl.as_ref(), *id, *x, *y).await;
                        continue;
                    }
                    if let Input::Value { id, v } = &input {
                        crate::control::set_value(ctl.as_ref(), *id, v).await;
                        continue;
                    }
                    // (No such field any more: the text goes nowhere, and the viewer's echo of it
                    // ends with the ack.)
                    if let Input::Text { id: Some(id), sel: Some(sel), .. } = &input
                        && !tokio::time::timeout(Duration::from_secs(2), crate::control::place(ctl.as_ref(), *id, *sel)).await.unwrap_or(false)
                    {
                        continue;
                    }
                    if let Ok((method, mut params)) = input.to_cdp() {
                        // Aimed at the node the viewer saw (layout may differ while loading).
                        if let Some(((nx, ny), (dx, dy))) = crate::control::aim(ctl.as_ref(), &input).await {
                            params["x"] = json!(nx);
                            params["y"] = json!(ny);
                            crate::trace(json!({ "ev": "GEOMETRY_DRIFT", "t": wall_ms(), "client": disp_client.id, "dx": dx, "dy": dy }));
                            eprintln!("domcast: GEOMETRY_DRIFT: a press landed {dx:.0},{dy:.0} px off its target; aimed at the target");
                        }
                        // Bounded: a page that stops answering must not hold later input.
                        if tokio::time::timeout(Duration::from_secs(2), ctl.cdp(method, params)).await.is_err() {
                            crate::trace(json!({ "ev": "dispatch_timeout", "t": wall_ms(), "method": method }));
                        }
                        // A press may have opened a picker the viewer draws itself.
                        if matches!(&input, Input::Mouse { t, .. } if t != "mouseMoved") {
                            let _ = tokio::time::timeout(Duration::from_secs(1), crate::control::close_picker(ctl.as_ref())).await;
                        }
                    }
                }
                if let Some(s) = seq {
                    disp_client.push_urgent(frame::encode_json(frame::INPUT_TIMING, 0, &json!({ "s": s, "recv": recv, "disp": wall_ms() })));
                    last = Some(s);
                }
            }
            let t_disp = wall_ms();
            if react {
                let _ = tokio::time::timeout(Duration::from_millis(150), ctl.settle()).await;
            }
            let t_settled = wall_ms();
            if let Some(s) = last {
                let begun = ctl.reads_started().await;
                disp_hub.lock().unwrap().settled(disp_client.id, s, begun);
                crate::trace(json!({ "ev": "disp", "t": wall_ms(), "client": disp_client.id, "s": s, "start": t_start,
                    "pauseWait": t_paused - t_start, "dispatch": t_disp - t_paused, "settle": t_settled - t_disp, "begun": begun }));
            }
            if react {
                ctl.resume_reads().await;
            }
        }
    });

    // The viewer's opening frame says what it has; join without it after `join_wait`.
    let mut pending: Option<Bytes> = None;
    match tokio::time::timeout(opts.join_wait, next_binary(&mut rx)).await {
        Ok(Some(b)) => match frame::decode(&b) {
            Ok((frame::RESUME, _, p)) => {
                let r: Resume = frame::decode_json(p).unwrap_or_default();
                hub.lock().unwrap().join(&client, r);
            }
            Ok((frame::HAVE, _, p)) => {
                let h: Have = frame::decode_json(p).unwrap_or_default();
                hub.lock().unwrap().join(&client, Resume { last_seq: None, have: h.have });
            }
            _ => {
                hub.lock().unwrap().join(&client, Resume::default());
                pending = Some(b);
            }
        },
        Ok(None) => {
            close(&hub, &client.id, &control, writer, pinger).await;
            return;
        }
        Err(_) => hub.lock().unwrap().join(&client, Resume::default()),
    }

    loop {
        let b = match pending.take() {
            Some(b) => b,
            None => match next_binary(&mut rx).await {
                Some(b) => b,
                None => break,
            },
        };
        let Ok((ty, _, p)) = frame::decode(&b) else { continue };
        match ty {
            frame::PING => {
                let mut v: Value = frame::decode_json(p).unwrap_or(json!({}));
                v["serverTime"] = json!(wall_ms());
                client.push_urgent(frame::encode_json(frame::PONG, 0, &v));
            }
            // The viewer's answer to our PING: a round trip for the pacer.
            frame::PONG => {
                let v: Value = frame::decode_json(p).unwrap_or(json!({}));
                if let Some(sent) = v["serverTime"].as_f64() {
                    client.rtt(wall_ms() - sent);
                }
            }
            frame::HAVE => {
                let h: Have = frame::decode_json(p).unwrap_or_default();
                client.have(h.have);
            }
            frame::GOT => {
                let v: Value = frame::decode_json(p).unwrap_or(json!({}));
                client.got(v["n"].as_u64().unwrap_or(0) as usize);
            }
            frame::WANT => {
                let v: Value = frame::decode_json(p).unwrap_or(json!({}));
                let want: Vec<String> = v["want"].as_array().map(|a| a.iter().filter_map(|h| h.as_str().map(String::from)).collect()).unwrap_or_default();
                client.want(&hub, &want, v["n"].as_u64());
            }
            frame::CONTROL_REQUEST => {
                let change = hub.lock().unwrap().request_control(client.id);
                if change == ControlChange::Granted {
                    eprintln!("domcast: viewer {} took control", client.id);
                    mark(&control, "control", format!("viewer {} took control", client.id), Some(client.id)).await;
                }
            }
            frame::CONTROL_RELEASE => {
                if hub.lock().unwrap().release_control(client.id) {
                    eprintln!("domcast: viewer {} released control", client.id);
                    mark(&control, "control", format!("viewer {} released control", client.id), None).await;
                }
            }
            frame::NAV | frame::VIEWPORT => {
                if hub.lock().unwrap().controller() != Some(client.id) {
                    continue;
                }
                let Some(ctl) = control.get() else { continue };
                if ty == frame::VIEWPORT {
                    let v: Value = frame::decode_json(p).unwrap_or(json!({}));
                    let (w, h) = viewport_size(v["w"].as_f64().unwrap_or(0.0), v["h"].as_f64().unwrap_or(0.0));
                    ctl.set_viewport(w, h).await;
                    continue;
                }
                let Ok(nav) = frame::decode_json::<Nav>(p) else { continue };
                crate::trace(json!({ "ev": "navin", "t": wall_ms(), "client": client.id, "s": nav.s, "op": nav.op }));
                // A navigation can take as long as the server takes to answer: it runs on its
                // own, so input keeps flowing meanwhile. Its outcome goes back to the viewer.
                // What the stream has published before this navigation: a commit after it (a new
                // document, a same-document URL change) is this navigation's or a later one's.
                let from = hub.lock().unwrap().seq();
                let ctl = ctl.clone();
                let nav_client = client.clone();
                tokio::spawn(async move {
                    let r = nav.run(ctl.as_ref()).await;
                    crate::trace(json!({ "ev": "navrun", "t": wall_ms(), "s": nav.s, "ok": r.is_ok() }));
                    let (ok, new_doc, url, error) = match &r {
                        Ok(st) => (true, st.new_doc, st.url.clone(), None),
                        Err(e) => (false, false, None, Some(e.clone())),
                    };
                    nav_client.push_urgent(frame::encode_json(frame::NAV_RESULT, 0, &json!({ "s": nav.s, "ok": ok, "newDoc": new_doc, "from": from, "url": url, "error": error })));
                    match r {
                        Ok(st) => {
                            ctl.mark("control".into(), Some(format!("viewer {}: {}", nav_client.id, st.label)), Some(json!({ "holder": nav_client.id, "nav": nav.op }))).await;
                        }
                        Err(e) => eprintln!("domcast: viewer {} {}: {e}", nav_client.id, nav.op),
                    }
                });
            }
            frame::INPUT => {
                let recv = wall_ms();
                // `{s, in: [...]}` (numbered) or a bare input / array of inputs.
                let (seq, raw) = match frame::decode_json::<Value>(p) {
                    Ok(Value::Object(mut o)) if o.contains_key("in") => (o.get("s").and_then(Value::as_u64), o.remove("in").unwrap_or(Value::Null)),
                    Ok(v) => (None, v),
                    Err(_) => (None, Value::Null),
                };
                if hub.lock().unwrap().controller() != Some(client.id) {
                    crate::trace(json!({ "ev": "rejected", "t": recv, "client": client.id, "s": seq }));
                    // Not applied, but acked: a viewer that lost control drops its predictions.
                    if let Some(s) = seq {
                        hub.lock().unwrap().settled(client.id, s, 0);
                    }
                    continue;
                }
                let inputs: Vec<Input> = match raw {
                    Value::Array(a) => a.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect(),
                    Value::Null => Vec::new(),
                    v => serde_json::from_value(v).ok().into_iter().collect(),
                };
                crate::trace(json!({ "ev": "in", "t": recv, "client": client.id, "s": seq,
                    "k": inputs.iter().map(|i| match i { Input::Mouse { t, .. } | Input::Key { t, .. } => t.as_str(), Input::Wheel { .. } => "wheel", Input::Text { .. } => "text", Input::Choice { .. } => "choice", Input::Scroll { .. } => "scroll", Input::Value { .. } => "value", Input::Dialog { .. } => "dialog" }).collect::<Vec<_>>(),
                    "q": client.queue_state() }));
                // A dialog answer goes at once, never behind the dispatch queue: the input that
                // opened the dialog does not return until the dialog is answered.
                let (answers, inputs): (Vec<Input>, Vec<Input>) = inputs.into_iter().partition(|i| matches!(i, Input::Dialog { .. }));
                if let Some(ctl) = control.get() {
                    for a in answers {
                        if let Ok((method, params)) = a.to_cdp() {
                            let ctl = ctl.clone();
                            tokio::spawn(async move { ctl.cdp(method, params).await });
                        }
                    }
                }
                let _ = input_tx.send((seq, inputs, recv));
            }
            _ => {}
        }
    }
    // A dispatcher stopped mid-pause leaves a pause that expires by itself (the engine's
    // pause is a lease), so there is nothing to undo here.
    dispatcher.abort();
    close(&hub, &client.id, &control, writer, pinger).await;
}

async fn close(hub: &Arc<Mutex<Hub>>, id: &u64, control: &SharedControl, writer: JoinHandle<()>, pinger: JoinHandle<()>) {
    pinger.abort();
    let released = hub.lock().unwrap().disconnect(*id);
    if released {
        mark(control, "control", format!("viewer {id} disconnected; control released"), None).await;
    }
    let _ = writer.await;
}

async fn mark(control: &SharedControl, name: &str, label: String, holder: Option<u64>) {
    if let Some(ctl) = control.get() {
        ctl.mark(name.to_string(), Some(label), Some(json!({ "holder": holder }))).await;
    }
}

async fn next_binary<S>(rx: &mut S) -> Option<Bytes>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        match rx.next().await? {
            Ok(Message::Binary(b)) => return Some(b),
            Ok(Message::Close(_)) | Err(_) => return None,
            Ok(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_scopes() {
        let mut o = ServerOpts::new("127.0.0.1:0".parse().unwrap(), "view".into());
        assert_eq!(authorize(&o, &[]), None, "no token, no stream (loopback included)");
        assert_eq!(authorize(&o, &["ctl".into()]), None);
        o.control_token = Some("ctl".into());
        assert_eq!(authorize(&o, &["ctl".into()]), Some(true));
        assert_eq!(authorize(&o, &[]), None);
        assert_eq!(authorize(&o, &["nope".into()]), None);
        assert_eq!(authorize(&o, &["domcast".into(), "view".into()]), Some(false));
        assert_eq!(authorize(&o, &["ctl".into()]), Some(true));
        assert_eq!(query_param("a=1&t=x%2By+z", "t").as_deref(), Some("x+y z"));
    }

    #[test]
    fn random_tokens() {
        let (a, b) = (random_token().unwrap(), random_token().unwrap());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert_ne!(a, "0".repeat(32));
    }

    #[test]
    fn origins() {
        let mut o = ServerOpts::new("127.0.0.1:0".parse().unwrap(), "view".into());
        let ok = |o: &ServerOpts, origin: Option<&str>, host: &str| origin_allowed(o, origin, Some(host));
        assert!(ok(&o, None, "127.0.0.1:4174"), "no Origin: not a browser page");
        assert!(ok(&o, Some("http://127.0.0.1:4173"), "127.0.0.1:4174"), "`play`'s page on the same host");
        assert!(ok(&o, Some("http://LOCALHOST:4175/"), "localhost:4174"));
        assert!(ok(&o, Some("https://[::1]:9"), "[::1]:4174"));
        assert!(!ok(&o, Some("https://evil.example"), "127.0.0.1:4174"));
        assert!(!ok(&o, Some("http://127.0.0.1.evil.example"), "127.0.0.1:4174"));
        assert!(!ok(&o, Some("null"), "127.0.0.1:4174"));
        assert!(!ok(&o, Some("file://"), "127.0.0.1:4174"));
        assert!(!origin_allowed(&o, Some("http://127.0.0.1:1"), None), "no Host: nothing is own");
        o.allow_origins.push("https://docs.example".into());
        assert!(ok(&o, Some("https://docs.example"), "127.0.0.1:4174"));
        assert!(!ok(&o, Some("https://docs.example.evil"), "127.0.0.1:4174"));
    }
}
