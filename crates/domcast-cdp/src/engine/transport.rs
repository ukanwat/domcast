use serde_json::Value;
use std::future::Future;
use thiserror::Error;

/// `Send` on native targets, no bound on `wasm32` (where JS futures are `!Send`).
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + ?Sized> MaybeSend for T {}
#[cfg(target_arch = "wasm32")]
pub trait MaybeSend {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSend for T {}

/// `Sync` on native targets, no bound on `wasm32`.
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSync: Sync {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Sync + ?Sized> MaybeSync for T {}
#[cfg(target_arch = "wasm32")]
pub trait MaybeSync {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSync for T {}

/// One CDP event (`{ method, params }`) of the recorded page (`session: None`) or of one of its
/// auto-attached child targets (out-of-process iframes), identified by their flat session id.
#[derive(Debug, Clone)]
pub struct TransportEvent {
    pub method: String,
    pub params: Value,
    pub session: Option<String>,
    /// Wire position of the event on its connection (0 when the transport does not track it).
    pub seq: u64,
}

impl TransportEvent {
    pub fn new(method: impl Into<String>, params: Value) -> Self {
        Self {
            method: method.into(),
            params,
            session: None,
            seq: 0,
        }
    }

    /// An event from an attached child target session.
    pub fn child(method: impl Into<String>, params: Value, session: impl Into<String>) -> Self {
        Self {
            method: method.into(),
            params,
            session: Some(session.into()),
            seq: 0,
        }
    }
}

#[derive(Debug, Clone, Error)]
pub enum TransportError {
    /// The page/debugger connection is gone (tab closed, WebSocket dropped, detached).
    #[error("CDP transport disconnected")]
    Disconnected,
    #[error("CDP command '{method}' timed out")]
    Timeout { method: String },
    /// The browser answered with a CDP error object.
    #[error("CDP error on '{method}' (code {code}): {message}")]
    Protocol {
        method: String,
        code: i64,
        message: String,
    },
    #[error("CDP transport error: {0}")]
    Other(String),
}

/// The only thing the recording engine needs from a browser: send a CDP command to the
/// recorded page and receive that page's CDP events.
///
/// Implementations:
/// - native: `WsTransport` (feature `native`) over a `tokio-tungstenite` WebSocket;
/// - extension: a wasm-bindgen wrapper around `chrome.debugger.sendCommand` /
///   `chrome.debugger.onEvent` for one attached tab.
///
/// The transport owns page scoping (`tabId`, the page's flat `sessionId`) and timeouts. Child
/// targets the engine auto-attaches (`Target.setAutoAttach({flatten: true})`, e.g.
/// out-of-process iframes) are addressed by their flat session id: `session: None` is the page.
pub trait CdpTransport: MaybeSend + MaybeSync {
    /// Sends `method` with `params` to the page (`session: None`) or a child session,
    /// resolving to the CDP `result` object.
    fn send(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value, TransportError>> + MaybeSend;

    /// Like [`Self::send`], but the result is handed back only after every event received
    /// before the response (CDP delivers a connection's events and responses in order) has
    /// been processed by the event loop. State reads use it, so the engine sees a read together
    /// with every change reported before it. Transports that cannot observe that order (or
    /// push-style hosts that deliver in order themselves) may keep this default.
    fn send_ordered(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value, TransportError>> + MaybeSend {
        self.send(session, method, params)
    }

    /// Next event for the recorded page; `None` once the transport is closed.
    ///
    /// Only used by [`RecordingSession::run`](super::RecordingSession::run). Push-style
    /// transports may instead call [`RecordingSession::handle_event`](super::RecordingSession::handle_event)
    /// directly and return `None` here.
    fn next_event(&self) -> impl Future<Output = Option<TransportEvent>> + MaybeSend;

    /// The JS dialog the page shows (`Page.javascriptDialogOpening` params), and the
    /// `Page.javascriptDialogClosed` params of the last one closed. Seen as the events arrive,
    /// ahead of the event loop: while a dialog is open the page answers no Runtime/DOM command,
    /// so a loop waiting on one would never get to the event. Default: not known.
    fn dialog(&self) -> (Option<Value>, Option<Value>) {
        (None, None)
    }

    /// Resolves once a JS dialog is open: the page answers nothing sent to it until it closes,
    /// so whoever waits on it stops waiting. Default: never.
    fn dialog_opened(&self) -> impl Future<Output = ()> + MaybeSend {
        std::future::pending()
    }
}

/// What a transport knows of the page's JS dialog (see [`CdpTransport::dialog`]), told of each
/// page event as it arrives.
#[derive(Default)]
pub struct DialogState(std::sync::Mutex<(Option<Value>, Option<Value>, Option<std::task::Waker>)>);

impl DialogState {
    pub fn on_event(&self, method: &str, params: &Value) {
        let mut d = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match method {
            "Page.javascriptDialogOpening" => {
                d.0 = Some(params.clone());
                if let Some(w) = d.2.take() {
                    w.wake();
                }
            }
            "Page.javascriptDialogClosed" => (d.0, d.1) = (None, Some(params.clone())),
            _ => {}
        }
    }

    pub fn get(&self) -> (Option<Value>, Option<Value>) {
        let d = self.0.lock().unwrap_or_else(|e| e.into_inner());
        (d.0.clone(), d.1.clone())
    }

    /// See [`CdpTransport::dialog_opened`]. One waiter at a time (the tick).
    pub fn opened(&self) -> impl Future<Output = ()> + '_ {
        std::future::poll_fn(|cx| {
            let mut d = self.0.lock().unwrap_or_else(|e| e.into_inner());
            d.2 = Some(cx.waker().clone());
            if d.0.is_some() { std::task::Poll::Ready(()) } else { std::task::Poll::Pending }
        })
    }
}

/// Monotonic millisecond clock injected by the host (`Instant` natively, `performance.now()` in JS).
pub trait Clock: MaybeSend + MaybeSync {
    fn now_ms(&self) -> u64;
}

impl<F: Fn() -> u64 + MaybeSend + MaybeSync> Clock for F {
    fn now_ms(&self) -> u64 {
        self()
    }
}
