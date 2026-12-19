//! wasm-bindgen exports: [`Recorder`] (the native `CdpRecorder` host flow over a JS transport)
//! and [`recording_metrics`].

use crate::metrics::{archive_end_metrics, tree_metrics};
use domcast_cdp::engine::{
    CdpTransport, RecordOpts, RecordingSession, TransportError, TransportEvent,
};
use domcast_format::{ColorScheme, DcastArchive, EventPayload};
use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt;
use futures_util::lock::Mutex;
use js_sys::{Function, JSON, Promise, Reflect, Uint8Array};
use serde::Deserialize;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, future_to_promise, spawn_local};

/// Same cadence as the native host (`CdpRecorder`).
const TICK_MS: i32 = 50;

fn global_fn(object: &str, name: &str) -> (JsValue, Function) {
    let global = js_sys::global();
    let this = if object.is_empty() { global.into() } else { Reflect::get(&global, &object.into()).unwrap_or(JsValue::UNDEFINED) };
    let f = Reflect::get(&this, &name.into()).ok().and_then(|f| f.dyn_into::<Function>().ok()).expect("host global missing");
    (this, f)
}

async fn sleep(ms: i32) {
    let (this, set_timeout) = global_fn("", "setTimeout");
    let p = Promise::new(&mut |resolve, _| {
        let _ = set_timeout.call2(&this, &resolve, &ms.into());
    });
    let _ = JsFuture::from(p).await;
}

/// JS value -> JSON without serde_json's recursion limit (deep DOMs nest two levels per node).
fn from_js(v: &JsValue) -> Result<Value, String> {
    if v.is_undefined() || v.is_null() {
        return Ok(json!({}));
    }
    let s = JSON::stringify(v).map_err(|e| format!("{e:?}"))?.as_string().unwrap_or_default();
    let mut de = serde_json::Deserializer::from_str(&s);
    de.disable_recursion_limit();
    Value::deserialize(&mut de).map_err(|e| e.to_string())
}

fn to_js(v: &Value) -> JsValue {
    JSON::parse(&v.to_string()).unwrap_or(JsValue::UNDEFINED)
}

fn prop(v: &JsValue, key: &str) -> JsValue {
    Reflect::get(v, &key.into()).unwrap_or(JsValue::UNDEFINED)
}

/// A rejected `send`: `{ code, message }` is a CDP error; an Error with `disconnected: true` or
/// `timeout: true` maps to those transport errors.
fn transport_error(method: &str, e: JsValue) -> TransportError {
    let message = prop(&e, "message").as_string().or_else(|| e.as_string()).unwrap_or_else(|| format!("{e:?}"));
    if prop(&e, "disconnected").is_truthy() {
        TransportError::Disconnected
    } else if prop(&e, "timeout").is_truthy() {
        TransportError::Timeout { method: method.to_string() }
    } else if let Some(code) = prop(&e, "code").as_f64() {
        TransportError::Protocol { method: method.to_string(), code: code as i64, message }
    } else {
        TransportError::Other(message)
    }
}

/// [`CdpTransport`] over a JS `send(sessionId | null, method, params) -> Promise<result>`;
/// events arrive through [`Recorder::push_event`] into a queue, read in order by the event
/// loop (like the native `WsTransport`'s broadcast receiver).
struct JsTransport {
    send: Function,
    events: Mutex<mpsc::UnboundedReceiver<TransportEvent>>,
    /// The page's open JS dialog and the last close, set as `pushEvent` receives them (ahead of
    /// the event loop, as the native `WsTransport` sees them; see [`CdpTransport::dialog`]).
    dialog: RefCell<(Option<Value>, Option<Value>)>,
}

impl CdpTransport for JsTransport {
    async fn send(&self, session: Option<&str>, method: &str, params: Value) -> Result<Value, TransportError> {
        let session = session.map(JsValue::from_str).unwrap_or(JsValue::NULL);
        let ret = self
            .send
            .call3(&JsValue::NULL, &session, &method.into(), &to_js(&params))
            .map_err(|e| transport_error(method, e))?;
        let result = JsFuture::from(Promise::resolve(&ret)).await.map_err(|e| transport_error(method, e))?;
        from_js(&result).map_err(TransportError::Other)
    }

    async fn next_event(&self) -> Option<TransportEvent> {
        self.events.lock().await.next().await
    }

    fn dialog(&self) -> (Option<Value>, Option<Value>) {
        self.dialog.borrow().clone()
    }
}

/// Recording options (camelCase JSON). Hosts attach to a tab that already exists, so
/// `emulate` defaults to false (the tab keeps its real size; the viewport is measured), as
/// with `domcast rec --cdp`.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Options {
    url: Option<String>,
    emulate: Option<bool>,
    viewport_width: Option<u32>,
    viewport_height: Option<u32>,
    dpr: Option<f64>,
    color_scheme: Option<ColorScheme>,
    trace: Option<bool>,
    keyframe_interval_ms: Option<u64>,
    canvas_fps: Option<u32>,
    /// Answer the page's JS dialogs (see `RecordOpts::answer_dialogs`). Off by default: whoever
    /// drives the page answers them.
    answer_dialogs: Option<bool>,
}

impl Options {
    fn record_opts(self) -> RecordOpts {
        let d = RecordOpts::default();
        RecordOpts {
            url: self.url,
            emulate: self.emulate.unwrap_or(false),
            viewport_w: self.viewport_width.unwrap_or(d.viewport_w),
            viewport_h: self.viewport_height.unwrap_or(d.viewport_h),
            dpr: self.dpr.unwrap_or(d.dpr),
            color_scheme: self.color_scheme.unwrap_or(d.color_scheme),
            trace: self.trace.unwrap_or(false),
            keyframe_interval_ms: self.keyframe_interval_ms.unwrap_or(d.keyframe_interval_ms),
            canvas_fps: self.canvas_fps.unwrap_or(d.canvas_fps),
            answer_dialogs: self.answer_dialogs.unwrap_or(d.answer_dialogs),
            ..d
        }
    }
}

struct Inner {
    session: RecordingSession<JsTransport>,
    tx: RefCell<Option<mpsc::UnboundedSender<TransportEvent>>>,
    stopping: Cell<bool>,
    pump_waker: RefCell<Option<std::task::Waker>>,
    loops: RefCell<Vec<oneshot::Receiver<()>>>,
    navigates: bool,
}

/// One recording of one page through a JS CDP transport.
#[wasm_bindgen]
pub struct Recorder {
    inner: Rc<Inner>,
}

fn err(e: impl std::fmt::Display) -> JsValue {
    js_sys::Error::new(&e.to_string()).into()
}

#[wasm_bindgen]
impl Recorder {
    /// `send(sessionId | null, method, params)` must resolve to the CDP `result` object of the
    /// recorded page (`sessionId` null) or of an auto-attached child session.
    #[wasm_bindgen(constructor)]
    pub fn new(send: Function, options_json: Option<String>) -> Result<Recorder, JsValue> {
        let options: Options = match options_json.as_deref().map(str::trim) {
            None | Some("") => Options::default(),
            Some(s) => serde_json::from_str(s).map_err(err)?,
        };
        let opts = options.record_opts();
        let navigates = opts.url.is_some();
        let (tx, rx) = mpsc::unbounded();
        let (perf, now) = global_fn("performance", "now");
        let t0 = now.call0(&perf).ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
        let clock = move || (now.call0(&perf).ok().and_then(|v| v.as_f64()).unwrap_or(t0) - t0).max(0.0) as u64;
        let created_at = js_sys::Date::new_0().to_iso_string().as_string().unwrap_or_default();
        let transport = JsTransport { send, events: Mutex::new(rx), dialog: RefCell::default() };
        Ok(Recorder {
            inner: Rc::new(Inner {
                session: RecordingSession::new(transport, opts, created_at, clock),
                tx: RefCell::new(Some(tx)),
                stopping: Cell::new(false),
                pump_waker: RefCell::new(None),
                loops: RefCell::new(Vec::new()),
                navigates,
            }),
        })
    }

    /// Queues one CDP event of the page (`sessionId` null/undefined) or of a child session.
    /// Call it synchronously from the transport's event callback: order is preserved.
    #[wasm_bindgen(js_name = pushEvent)]
    pub fn push_event(&self, method: String, params: JsValue, session_id: Option<String>) {
        let Some(tx) = self.inner.tx.borrow().as_ref().cloned() else { return };
        let page = session_id.is_none();
        let params = match from_js(&params) {
            Ok(p) => p,
            // An event we cannot read would desync the mirror: re-snapshot instead.
            Err(_) => {
                let _ = tx.unbounded_send(TransportEvent::new(domcast_cdp::engine::RESYNC_EVENT, json!({})));
                return;
            }
        };
        if page {
            let mut d = self.inner.session.transport().dialog.borrow_mut();
            match method.as_str() {
                "Page.javascriptDialogOpening" => d.0 = Some(params.clone()),
                "Page.javascriptDialogClosed" => *d = (None, Some(params.clone())),
                _ => {}
            }
        }
        let ev = match session_id {
            Some(s) => TransportEvent::child(method, params, s),
            None => TransportEvent::new(method, params),
        };
        let _ = tx.unbounded_send(ev);
    }

    /// Enables domains and installs the interaction reporter, starts the event and tick loops,
    /// navigates if `url` was given, and waits (up to 15 s with a URL, else 5 s) for the first
    /// keyframe. Resolves to whether a keyframe was captured.
    pub fn start(&self) -> Promise {
        let inner = self.inner.clone();
        future_to_promise(async move {
            inner.session.setup().await.map_err(err)?;

            let (done_tx, done_rx) = oneshot::channel();
            let runner = inner.clone();
            spawn_local(async move {
                // Ends when `stop` closes the queue, after every event queued before that.
                while let Some(ev) = runner.session.transport().next_event().await {
                    runner.session.handle_event(ev).await;
                }
                let _ = done_tx.send(());
            });
            // Sheet text and asset byte reads, run as they are queued (as natively).
            let (pump_tx, pump_rx) = oneshot::channel();
            let pumper = inner.clone();
            spawn_local(async move {
                let stopped = futures_util::future::poll_fn(|cx| {
                    if pumper.stopping.get() {
                        return std::task::Poll::Ready(());
                    }
                    *pumper.pump_waker.borrow_mut() = Some(cx.waker().clone());
                    std::task::Poll::Pending
                });
                futures_util::pin_mut!(stopped);
                loop {
                    let queued = pumper.session.work_queued();
                    futures_util::pin_mut!(queued);
                    if let futures_util::future::Either::Right(_) = futures_util::future::select(queued, stopped.as_mut()).await {
                        break;
                    }
                    pumper.session.pump().await;
                }
                let _ = pump_tx.send(());
            });
            let (tick_tx, tick_rx) = oneshot::channel();
            let ticker = inner.clone();
            spawn_local(async move {
                loop {
                    sleep(TICK_MS).await;
                    if ticker.stopping.get() {
                        break;
                    }
                    ticker.session.tick().await;
                }
                let _ = tick_tx.send(());
            });
            inner.loops.borrow_mut().extend([done_rx, tick_rx, pump_rx]);

            inner.session.begin().await.map_err(err)?;
            let wait_ms = if inner.navigates { 15_000 } else { 5_000 };
            let mut waited = 0;
            while waited < wait_ms && !inner.session.has_keyframe().await {
                sleep(TICK_MS).await;
                waited += TICK_MS;
            }
            Ok(inner.session.has_keyframe().await.into())
        })
    }

    /// Adds a named marker; resolves to its timeline time in ms.
    pub fn mark(&self, name: String, label: Option<String>, selector: Option<String>, data_json: Option<String>) -> Promise {
        let inner = self.inner.clone();
        future_to_promise(async move {
            let data = match data_json {
                Some(s) => Some(serde_json::from_str::<Value>(&s).map_err(err)?),
                None => None,
            };
            let t = inner.session.mark(&name, label.as_deref(), selector.as_deref(), data).await;
            Ok(JsValue::from_f64(t as f64))
        })
    }

    /// Live status JSON: `{ keyframe, reads, dialog }` (`dialog`: the page's open JS dialog as
    /// the recording knows it, `{type, message, default, url}`, or null).
    pub fn status(&self) -> Promise {
        let inner = self.inner.clone();
        future_to_promise(async move {
            let s = json!({
                "keyframe": inner.session.has_keyframe().await,
                "reads": inner.session.read_stats().await,
                "dialog": inner.session.dialog(),
            });
            Ok(s.to_string().into())
        })
    }

    /// Ends the recording: resolves to `{ bytes: Uint8Array, report: string }` where `report`
    /// is JSON `{ selfCheck, reads, unresolved, lost, final }` (`final`: metrics of the engine's
    /// final state read). Rejects if no page state was ever captured.
    pub fn stop(&self) -> Promise {
        let inner = self.inner.clone();
        future_to_promise(async move {
            // Every event the page sent before stop is queued once a no-op command's response is
            // in (hosts deliver a connection's events before its later responses, and `pushEvent`
            // queues synchronously): a CDP round-trip barrier. Closing the queue then ends the
            // event loop after those; `finish` does a final state read.
            // A page blocked by a JS dialog answers nothing: no barrier, and the loops are left
            // (as the native host aborts its tasks), since one may wait on a command it never
            // answers; its last state read stands (see `RecordingSession::end`).
            let blocked = inner.session.transport().dialog().0.is_some();
            if !blocked {
                let _ = inner.session.barrier().await;
            }
            inner.stopping.set(true);
            if let Some(w) = inner.pump_waker.borrow_mut().take() {
                w.wake();
            }
            inner.tx.borrow_mut().take();
            let loops: Vec<_> = inner.loops.borrow_mut().drain(..).collect();
            if !blocked {
                for l in loops {
                    let _ = l.await;
                }
            }
            let pending = inner.session.finish().await;
            if !pending.document().events.iter().any(|e| matches!(e.payload, EventPayload::Kf(_))) {
                return Err(err(
                    "no page state was ever captured (the page never rendered a document, or every read failed)",
                ));
            }
            let report = json!({
                "selfCheck": pending.self_check,
                "reads": inner.session.read_stats().await,
                "unresolved": pending.missing_urls(),
                "lost": pending.lost_assets(),
                "final": pending.final_frame.as_ref().map(|f| tree_metrics(&f.tree)),
            });
            let archive = pending.finalize().map_err(err)?;
            let bytes = archive.encode().map_err(err)?;
            let out = js_sys::Object::new();
            Reflect::set(&out, &"bytes".into(), &Uint8Array::from(bytes.as_slice()))?;
            Reflect::set(&out, &"report".into(), &report.to_string().into())?;
            Ok(out.into())
        })
    }
}

/// Metrics JSON of a `.dcast` recording's end state (decoded and replayed by domcast-format).
#[wasm_bindgen(js_name = recordingMetrics)]
pub fn recording_metrics(bytes: &[u8]) -> Result<String, JsValue> {
    let archive = DcastArchive::decode(bytes).map_err(err)?;
    let m = archive_end_metrics(&archive).map_err(err)?;
    serde_json::to_string(&m).map_err(err)
}
