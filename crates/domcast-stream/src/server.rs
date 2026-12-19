//! The WebSocket endpoint: token auth, one writer and one reader per viewer, PING every second.
//! Host and Origin are not checked (preview proxies rewrite Host); the token is the access
//! control, and without one the server only binds to loopback.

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
    /// Viewer token. Without one, anyone who can reach the (loopback-only) port may watch.
    pub token: Option<String>,
    /// Control-scope token (also allows watching). Without one, takeover is off.
    pub control_token: Option<String>,
    pub ping_every: Duration,
    /// How long to wait for the viewer's opening `RESUME`/`HAVE` before sending the state.
    pub join_wait: Duration,
}

impl ServerOpts {
    pub fn new(addr: SocketAddr) -> Self {
        Self {
            addr,
            token: None,
            control_token: None,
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
        if opts.token.is_none() && !opts.addr.ip().is_loopback() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("refusing to stream on {} without --token (only loopback is open)", opts.addr),
            ));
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

fn eq_ct(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// `Some(can_control)` if the offered credentials allow watching.
fn authorize(opts: &ServerOpts, offered: &[String]) -> Option<bool> {
    let has = |t: &Option<String>| t.as_ref().is_some_and(|t| offered.iter().any(|o| eq_ct(o, t)));
    if has(&opts.control_token) {
        Some(true)
    } else if opts.token.is_none() || has(&opts.token) {
        Some(false)
    } else {
        None
    }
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
            if tx.send(Message::Binary(b)).await.is_err() {
                break;
            }
        }
        let _ = tx.close().await;
    });
    let ping_client = client.clone();
    let ping_hub = hub.clone();
    let every = opts.ping_every;
    let pinger = tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        loop {
            tick.tick().await;
            let t0 = ping_hub.lock().unwrap().t0();
            ping_client.push_urgent(frame::encode_json(frame::PING, 0, &json!({ "serverTime": wall_ms(), "t0": t0 })));
        }
    });

    // Acks: after the latest dispatched input the page gets one rendering opportunity, then
    // the next state read acks it. Only the newest pending seq is settled (older ones are
    // covered by it), so a burst of input never builds a backlog here.
    let (settle_tx, mut settle_rx) = tokio::sync::mpsc::unbounded_channel::<u64>();
    let settle_hub = hub.clone();
    let settle_control = control.clone();
    let settle_id = client.id;
    let settler = tokio::spawn(async move {
        while let Some(mut s) = settle_rx.recv().await {
            while let Ok(next) = settle_rx.try_recv() {
                s = next;
            }
            let Some(ctl) = settle_control.get() else { continue };
            let begun = match tokio::time::timeout(Duration::from_millis(500), ctl.settle()).await {
                Ok(b) => b,
                Err(_) => continue,
            };
            settle_hub.lock().unwrap().settled(settle_id, s, begun);
            ctl.request_read().await;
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
            frame::HAVE => {
                let h: Have = frame::decode_json(p).unwrap_or_default();
                client.have(h.have);
            }
            frame::WANT => {
                let v: Value = frame::decode_json(p).unwrap_or(json!({}));
                let want: Vec<String> = v["want"].as_array().map(|a| a.iter().filter_map(|h| h.as_str().map(String::from)).collect()).unwrap_or_default();
                client.want(&hub, &want);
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
                match nav.run(ctl.as_ref()).await {
                    Ok(label) => {
                        ctl.mark("control".into(), Some(format!("viewer {}: {label}", client.id)), Some(json!({ "holder": client.id, "nav": nav.op }))).await;
                    }
                    Err(e) => eprintln!("domcast: viewer {} {}: {e}", client.id, nav.op),
                }
            }
            frame::INPUT => {
                let recv = wall_ms();
                let numbered = |p: &[u8]| frame::decode_json::<Value>(p).ok().and_then(|v| v.get("s").and_then(Value::as_u64));
                if hub.lock().unwrap().controller() != Some(client.id) {
                    // Not applied, but acked: a viewer that lost control drops its predictions.
                    if let Some(s) = numbered(p) {
                        hub.lock().unwrap().settled(client.id, s, 0);
                    }
                    continue;
                }
                let Some(ctl) = control.get() else { continue };
                // `{s, in: [...]}` (numbered) or a bare input / array of inputs.
                let (seq, raw) = match frame::decode_json::<Value>(p) {
                    Ok(Value::Object(mut o)) if o.contains_key("in") => (o.get("s").and_then(Value::as_u64), o.remove("in").unwrap_or(Value::Null)),
                    Ok(v) => (None, v),
                    Err(_) => (None, Value::Null),
                };
                let inputs: Vec<Input> = match raw {
                    Value::Array(a) => a.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect(),
                    Value::Null => Vec::new(),
                    v => serde_json::from_value(v).ok().into_iter().collect(),
                };
                for input in inputs {
                    if let Ok((method, params)) = input.to_cdp() {
                        let _ = ctl.cdp(method, params).await;
                    }
                }
                if let Some(s) = seq {
                    client.push_urgent(frame::encode_json(frame::INPUT_TIMING, 0, &json!({ "s": s, "recv": recv, "disp": wall_ms() })));
                    let _ = settle_tx.send(s);
                }
            }
            _ => {}
        }
    }
    settler.abort();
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
        let mut o = ServerOpts::new("127.0.0.1:0".parse().unwrap());
        assert_eq!(authorize(&o, &[]), Some(false), "no token: open on loopback, view only");
        o.control_token = Some("ctl".into());
        assert_eq!(authorize(&o, &["ctl".into()]), Some(true));
        o.token = Some("view".into());
        assert_eq!(authorize(&o, &[]), None);
        assert_eq!(authorize(&o, &["nope".into()]), None);
        assert_eq!(authorize(&o, &["domcast".into(), "view".into()]), Some(false));
        assert_eq!(authorize(&o, &["ctl".into()]), Some(true));
        assert_eq!(query_param("a=1&t=x%2By+z", "t").as_deref(), Some("x+y z"));
    }
}
