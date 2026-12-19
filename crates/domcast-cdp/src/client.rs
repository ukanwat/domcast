use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use thiserror::Error;
use tokio::sync::{Mutex, broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Error)]
pub enum CdpError {
    #[error("WebSocket connection to '{url}' failed: {message}")]
    Connect { url: String, message: String },
    #[error("CDP disconnected")]
    Disconnected,
    #[error("CDP command '{method}' timed out after {timeout:?}")]
    Timeout { method: String, timeout: Duration },
    #[error("CDP error on '{method}' (code {code}): {message}")]
    Protocol {
        method: String,
        code: i64,
        message: String,
    },
    #[error("CDP JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Parses a CDP frame without serde_json's recursion limit (deep DOMs nest two JSON levels
/// per DOM level), growing the stack on demand instead of overflowing it.
fn parse_deep(text: &str) -> Result<Value, serde_json::Error> {
    use serde::Deserialize;
    let mut de = serde_json::Deserializer::from_str(text);
    de.disable_recursion_limit();
    Value::deserialize(serde_stacker::Deserializer::new(&mut de))
}

/// The top-level `"id"` of a CDP response frame, found without parsing the whole frame.
fn frame_id(text: &str) -> Option<u64> {
    let head = &text[..text.len().min(64)];
    let rest = head.split("\"id\":").nth(1)?;
    rest.trim_start().split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

#[derive(Debug, Clone)]
pub struct CdpEvent {
    pub method: String,
    pub params: Value,
    pub session_id: Option<String>,
    /// Position among all events of this connection, in wire order (1, 2, ...).
    pub seq: u64,
}

impl CdpEvent {
    /// Stands in for an event that could not be read: something changed that the reader can't
    /// say ([`crate::engine::RESYNC_EVENT`]; the recorder reads the whole state again).
    pub fn resync(seq: u64) -> Self {
        Self { method: crate::engine::RESYNC_EVENT.to_string(), params: Value::Object(Default::default()), session_id: None, seq }
    }
}

/// A response and the `seq` of the last event received before it on the wire.
type Response = (Result<Value, CdpError>, u64);
type PendingMap = Arc<Mutex<HashMap<u64, (String, oneshot::Sender<Response>)>>>;

/// Async multiplexed CDP JSON-RPC WebSocket client.
#[derive(Clone)]
pub struct CdpClient {
    tx: mpsc::UnboundedSender<String>,
    next_id: Arc<AtomicU64>,
    pending: PendingMap,
    events: broadcast::Sender<CdpEvent>,
    /// `seq` of the last event received (wire order).
    events_seq: Arc<AtomicU64>,
    closed: Arc<AtomicBool>,
    default_timeout: Duration,
}

impl CdpClient {
    pub async fn connect(ws_url: &str) -> Result<Self, CdpError> {
        let mut config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default();
        // Allow large CDP payloads (screenshots, stylesheet text, DOM snapshots, response bodies).
        config.max_message_size = Some(256 * 1024 * 1024);
        config.max_frame_size = Some(64 * 1024 * 1024);

        let (ws_stream, _) = tokio_tungstenite::connect_async_with_config(ws_url, Some(config), false)
            .await
            .map_err(|e| CdpError::Connect {
                url: ws_url.to_string(),
                message: e.to_string(),
            })?;

        let (mut write, mut read) = ws_stream.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let (events_tx, _) = broadcast::channel::<CdpEvent>(1 << 16);
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));

        let closed_writer = closed.clone();
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if write.send(Message::Text(msg.into())).await.is_err() {
                    closed_writer.store(true, Ordering::SeqCst);
                    break;
                }
            }
            let _ = write.close().await;
            closed_writer.store(true, Ordering::SeqCst);
        });

        let pending_reader = pending.clone();
        let events_reader = events_tx.clone();
        let events_seq = Arc::new(AtomicU64::new(0));
        let seq_reader = events_seq.clone();
        let closed_reader = closed.clone();
        let debug = std::env::var_os("DOMCAST_CDP_DEBUG").is_some();
        tokio::spawn(async move {
            while let Some(frame_res) = read.next().await {
                let text = match frame_res {
                    Ok(Message::Text(t)) => t.to_string(),
                    Ok(Message::Binary(b)) => match String::from_utf8(b.to_vec()) {
                        Ok(s) => s,
                        // Unreadable: if it was an event, a change went missing.
                        Err(_) => {
                            let seq = seq_reader.fetch_add(1, Ordering::SeqCst) + 1;
                            let _ = events_reader.send(CdpEvent::resync(seq));
                            continue;
                        }
                    },
                    Ok(Message::Close(frame)) => {
                        if debug {
                            eprintln!("[domcast-cdp] websocket closed: {frame:?}");
                        }
                        break;
                    }
                    Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Frame(_)) => continue,
                    Err(e) => {
                        if debug {
                            eprintln!("[domcast-cdp] websocket read error: {e}");
                        }
                        break;
                    }
                };

                let val = match parse_deep(&text) {
                    Ok(v) => v,
                    Err(e) => {
                        // Never drop a response silently: fail its waiter with the parse error.
                        if let Some(id) = frame_id(&text) {
                            let entry = pending_reader.lock().await.remove(&id);
                            if let Some((method, responder)) = entry {
                                let _ = responder.send((
                                    Err(CdpError::Protocol {
                                        method,
                                        code: -32700,
                                        message: format!("unparseable CDP response: {e}"),
                                    }),
                                    seq_reader.load(Ordering::SeqCst),
                                ));
                            }
                        } else {
                            // An event that can't be read is a missed change: say so, as a
                            // transport drop does (the recorder re-reads the state).
                            if debug {
                                eprintln!("[domcast-cdp] unparseable CDP event: {e}");
                            }
                            let seq = seq_reader.fetch_add(1, Ordering::SeqCst) + 1;
                            let _ = events_reader.send(CdpEvent::resync(seq));
                        }
                        continue;
                    }
                };

                if let Some(id) = val.get("id").and_then(|v| v.as_u64()) {
                    let entry = {
                        let mut guard = pending_reader.lock().await;
                        guard.remove(&id)
                    };
                    if let Some((method, responder)) = entry {
                        let before = seq_reader.load(Ordering::SeqCst);
                        if let Some(err) = val.get("error") {
                            let code = err.get("code").and_then(|c| c.as_i64()).unwrap_or(-1);
                            let message = err
                                .get("message")
                                .and_then(|m| m.as_str())
                                .unwrap_or("unknown CDP error")
                                .to_string();
                            let _ = responder.send((
                                Err(CdpError::Protocol {
                                    method,
                                    code,
                                    message,
                                }),
                                before,
                            ));
                        } else {
                            let result = val.get("result").cloned().unwrap_or(Value::Null);
                            let _ = responder.send((Ok(result), before));
                        }
                    }
                } else if let Some(method) = val.get("method").and_then(|m| m.as_str()) {
                    let params = val.get("params").cloned().unwrap_or(Value::Null);
                    let session_id = val
                        .get("sessionId")
                        .and_then(|s| s.as_str())
                        .map(|s| s.to_string());
                    let seq = seq_reader.fetch_add(1, Ordering::SeqCst) + 1;
                    let _ = events_reader.send(CdpEvent {
                        method: method.to_string(),
                        params,
                        session_id,
                        seq,
                    });
                }
            }

            closed_reader.store(true, Ordering::SeqCst);
            let mut guard = pending_reader.lock().await;
            for (_, (_, waiter)) in guard.drain() {
                let _ = waiter.send((Err(CdpError::Disconnected), u64::MAX));
            }
        });

        Ok(Self {
            tx,
            next_id: Arc::new(AtomicU64::new(1)),
            pending,
            events: events_tx,
            events_seq,
            closed,
            default_timeout: Duration::from_secs(30),
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<CdpEvent> {
        self.events.subscribe()
    }

    /// `seq` of the last event received so far (wire order).
    pub fn events_seq(&self) -> u64 {
        self.events_seq.load(Ordering::SeqCst)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value, CdpError> {
        self.call_inner(None, method, params, self.default_timeout)
            .await
            .0
    }

    pub async fn call_session(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, CdpError> {
        self.call_inner(session_id, method, params, self.default_timeout)
            .await
            .0
    }

    pub async fn call_with_timeout(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CdpError> {
        self.call_inner(session_id, method, params, timeout).await.0
    }

    /// Like [`Self::call_with_timeout`], also returning the `seq` of the last event received
    /// before the response: CDP delivers events and responses of a connection in order, and
    /// this keeps that order observable.
    pub async fn call_ordered(&self, session_id: Option<&str>, method: &str, params: Value) -> (Result<Value, CdpError>, u64) {
        self.call_inner(session_id, method, params, self.default_timeout).await
    }

    async fn call_inner(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Response {
        if self.is_closed() {
            return (Err(CdpError::Disconnected), 0);
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (resp_tx, resp_rx) = oneshot::channel();
        {
            let mut guard = self.pending.lock().await;
            guard.insert(id, (method.to_string(), resp_tx));
        }

        let mut msg = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(sid) = session_id {
            msg["sessionId"] = Value::String(sid.to_string());
        }
        let encoded = match serde_json::to_string(&msg) {
            Ok(e) => e,
            Err(e) => return (Err(e.into()), 0),
        };
        if std::env::var_os("DOMCAST_CDP_DEBUG").is_some() {
            eprintln!("[domcast-cdp] -> {id} {method}");
        }
        if self.tx.send(encoded).is_err() {
            let mut guard = self.pending.lock().await;
            guard.remove(&id);
            return (Err(CdpError::Disconnected), 0);
        }

        match tokio::time::timeout(timeout, resp_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => (Err(CdpError::Disconnected), 0),
            Err(_) => {
                let mut guard = self.pending.lock().await;
                guard.remove(&id);
                (
                    Err(CdpError::Timeout {
                        method: method.to_string(),
                        timeout,
                    }),
                    0,
                )
            }
        }
    }

    /// Evaluates JS in the target runtime and returns the unwrapped JSON value (or throws).
    pub async fn eval_json(
        &self,
        session_id: Option<&str>,
        expression: &str,
        await_promise: bool,
        timeout: Duration,
    ) -> Result<Value, CdpError> {
        let res = self
            .call_with_timeout(
                session_id,
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "awaitPromise": await_promise,
                    "returnByValue": true,
                }),
                timeout,
            )
            .await?;
        if let Some(exc) = res.get("exceptionDetails") {
            let text = exc
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(|d| d.as_str())
                .or_else(|| exc.get("text").and_then(|t| t.as_str()))
                .unwrap_or("JavaScript evaluation failed");
            return Err(CdpError::Protocol {
                method: "Runtime.evaluate".into(),
                code: -32000,
                message: text.to_string(),
            });
        }
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// Fails every in-flight command (used when the connection is known to be gone).
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frames_deeper_than_serde_default_limit() {
        let depth = 5_000;
        let text = format!("{{\"id\":7,\"result\":{}0{}}}", "[".repeat(depth), "]".repeat(depth));
        assert!(serde_json::from_str::<Value>(&text).is_err(), "default limit rejects it");
        let v = parse_deep(&text).expect("deep frame parses");
        assert_eq!(v["id"], 7);
        assert_eq!(frame_id(&text), Some(7));
    }

    /// An event that can't be parsed is a missed change: it surfaces as `RESYNC_EVENT`, never
    /// dropped silently (REVIEW-V1 m8).
    #[tokio::test]
    async fn an_unparseable_event_raises_resync() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            // After the client's first command (it has subscribed by then).
            let _ = ws.next().await;
            ws.send(Message::Text(r#"{"method":"DOM.childNodeInserted","params":{"node":"#.into())).await.unwrap();
            ws.send(Message::Text(r#"{"method":"Page.loadEventFired","params":{}}"#.into())).await.unwrap();
            ws.send(Message::Text(r#"{"id":1,"result":{}}"#.into())).await.unwrap();
            let _ = ws.next().await;
        });
        let client = CdpClient::connect(&format!("ws://{addr}")).await.unwrap();
        let mut rx = client.subscribe();
        client.call("Page.enable", json!({})).await.unwrap();
        let first = rx.recv().await.unwrap();
        assert_eq!(first.method, crate::engine::RESYNC_EVENT);
        assert_eq!(rx.recv().await.unwrap().method, "Page.loadEventFired");
    }
}
