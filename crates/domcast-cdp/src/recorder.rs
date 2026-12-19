//! Native host for the recording engine: launches Chrome or attaches to `--cdp`, drives a
//! [`RecordingSession`] over a WebSocket [`WsTransport`], and packs the archive.

use crate::chrome::{
    ChromeLaunchOpts, ChromeProcess, ResolvedCdp, launch_chrome, pick_page_target, resolve_cdp_endpoint,
};
use crate::client::{CdpClient, CdpError, CdpEvent};
use crate::engine::{
    CdpTransport, RecordOpts, RecordingSession, SessionError, TransportError,
    TransportEvent,
};
use chrono::Utc;
use domcast_format::DcastArchive;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::{Mutex, broadcast};
use tokio::task::JoinHandle;

#[derive(Debug, Error)]
pub enum RecorderError {
    #[error(transparent)]
    Chrome(#[from] crate::chrome::ChromeError),
    #[error(transparent)]
    Cdp(#[from] CdpError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Format(#[from] domcast_format::DcastError),
    #[error("no page state was ever captured (the page never rendered a document, or every read failed)")]
    NoKeyframe,
    #[error("navigation failed: {0}")]
    NavigationFailed(String),
    /// The page's first state was not captured in time: something the engine waits for never
    /// answered (named in the message).
    #[error("no page state after {secs} s: {detail}")]
    KeyframeTimeout { secs: u64, detail: String },
    #[error("recorder error: {0}")]
    Other(String),
}

/// [`CdpTransport`] over a CDP WebSocket, scoped to one page (directly, or through a
/// flattened `Target.attachToTarget` session).
pub struct WsTransport {
    client: CdpClient,
    session_id: Option<String>,
    events: Mutex<broadcast::Receiver<CdpEvent>>,
    timeout: Duration,
    /// Events handled by the event loop (wire `seq`); ordered sends wait on it.
    processed: std::sync::atomic::AtomicU64,
    processed_changed: tokio::sync::Notify,
    /// `seq` of the last event handed to the event loop.
    returned: std::sync::atomic::AtomicU64,
    /// The page's open JS dialog and the last close (see [`CdpTransport::dialog`]).
    dialog: Arc<std::sync::Mutex<(Option<Value>, Option<Value>)>>,
}

impl WsTransport {
    /// Subscribes to events immediately, so nothing between attach and setup is lost.
    pub fn new(client: CdpClient, session_id: Option<String>) -> Self {
        let events = Mutex::new(client.subscribe());
        // Dialog events on their own receiver: never behind the event loop.
        let dialog: Arc<std::sync::Mutex<(Option<Value>, Option<Value>)>> = Arc::default();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let (mut rx, d, me) = (client.subscribe(), dialog.clone(), session_id.clone());
            rt.spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(ev) if ev.session_id == me => {
                            let mut d = d.lock().unwrap_or_else(|e| e.into_inner());
                            match ev.method.as_str() {
                                "Page.javascriptDialogOpening" => d.0 = Some(ev.params),
                                "Page.javascriptDialogClosed" => *d = (None, Some(ev.params)),
                                _ => {}
                            }
                        }
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
        Self {
            client,
            session_id,
            events,
            timeout: Duration::from_secs(15),
            processed: std::sync::atomic::AtomicU64::new(0),
            processed_changed: tokio::sync::Notify::new(),
            returned: std::sync::atomic::AtomicU64::new(0),
            dialog,
        }
    }

    pub fn client(&self) -> &CdpClient {
        &self.client
    }
}

fn transport_error(e: CdpError) -> TransportError {
    match e {
        CdpError::Disconnected => TransportError::Disconnected,
        CdpError::Timeout { method, .. } => TransportError::Timeout { method },
        CdpError::Protocol { method, code, message } => TransportError::Protocol { method, code, message },
        other => TransportError::Other(other.to_string()),
    }
}

impl WsTransport {
    fn set_processed(&self, seq: u64) {
        self.processed.fetch_max(seq, std::sync::atomic::Ordering::SeqCst);
        self.processed_changed.notify_waiters();
    }
}

impl CdpTransport for WsTransport {
    fn dialog(&self) -> (Option<Value>, Option<Value>) {
        self.dialog.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    async fn send(&self, session: Option<&str>, method: &str, params: Value) -> Result<Value, TransportError> {
        self.client
            .call_with_timeout(session.or(self.session_id.as_deref()), method, params, self.timeout)
            .await
            .map_err(transport_error)
    }

    async fn send_ordered(&self, session: Option<&str>, method: &str, params: Value) -> Result<Value, TransportError> {
        let (res, before) = self.client.call_ordered(session.or(self.session_id.as_deref()), method, params).await;
        // Every event that preceded this response on the wire is processed first.
        loop {
            let waiter = self.processed_changed.notified();
            if self.processed.load(std::sync::atomic::Ordering::SeqCst) >= before || self.client.is_closed() {
                break;
            }
            waiter.await;
        }
        res.map_err(transport_error)
    }

    async fn next_event(&self) -> Option<TransportEvent> {
        // The event loop asks for the next event only after handling the previous one.
        self.set_processed(self.returned.load(std::sync::atomic::Ordering::SeqCst));
        let mut rx = self.events.lock().await;
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    // An unreadable event has no session to say whose it was: the page's.
                    let mine = ev.session_id.as_deref() == self.session_id.as_deref() || ev.method == crate::engine::RESYNC_EVENT;
                    if mine || ev.session_id.is_some() {
                        self.returned.store(ev.seq, std::sync::atomic::Ordering::SeqCst);
                        let mut out = match ev.session_id {
                            Some(child) if !mine => TransportEvent::child(ev.method, ev.params, child),
                            _ => TransportEvent::new(ev.method, ev.params),
                        };
                        out.seq = ev.seq;
                        return Some(out);
                    }
                    // Not ours: nothing to process.
                    self.set_processed(ev.seq);
                }
                // Dropped events would desync the DOM mirror: ask the engine to re-snapshot.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let seq = self.client.events_seq();
                    self.returned.store(seq, std::sync::atomic::Ordering::SeqCst);
                    let mut out = TransportEvent::new(crate::engine::RESYNC_EVENT, json!({}));
                    out.seq = seq;
                    return Some(out);
                }
                Err(broadcast::error::RecvError::Closed) => {
                    self.set_processed(u64::MAX);
                    return None;
                }
            }
        }
    }
}

/// Stop-time verification and capture cost of a recording.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RecordReport {
    pub self_check: Option<crate::engine::SelfCheck>,
    pub reads: crate::engine::ReadStats,
    /// Frames still mid-navigation when the recording stopped (after waiting up to 3 s): the
    /// final state includes their partial documents.
    pub frames_loading_at_stop: usize,
    /// References in the document the browser never loaded (stripped, not fetched).
    pub unresolved: Vec<String>,
    /// References the page did load and show whose bytes the browser could not give again: the
    /// recording is not faithful.
    pub lost: Vec<crate::engine::LostAsset>,
    /// Host CPU time spent on pixel tiles (screencast decode, crop, encode), microseconds.
    pub tile_cpu_us: u64,
    /// The final engine state read (the instant the recording ends).
    #[serde(skip)]
    pub final_frame: Option<domcast_format::FrameSnapshot>,
}

/// Active recording of one page.
pub struct CdpRecorder {
    session: Arc<RecordingSession<WsTransport>>,
    chrome: Option<ChromeProcess>,
    tasks: Vec<JoinHandle<()>>,
    cdp_ws_url: String,
    target_id: Option<String>,
    allow_error_pages: bool,
}

impl CdpRecorder {
    /// Ends without a recording: stops the loops, closes our CDP session and shuts a launched
    /// Chrome down (an attached browser is left as it was).
    async fn abandon(&mut self) {
        for t in self.tasks.drain(..) {
            t.abort();
        }
        self.session.transport().client().close();
        if let Some(chrome) = self.chrome.take() {
            chrome.shutdown().await;
        }
    }

    /// Launches Chrome (or attaches to `opts.cdp_endpoint` / `opts.target` without opening a
    /// tab) and starts recording.
    pub async fn start(opts: RecordOpts) -> Result<Self, RecorderError> {
        Self::start_with_tap(opts, None).await
    }

    /// Like [`start`](Self::start), with a live [`Tap`](crate::engine::Tap) (e.g. a stream) in
    /// front of the archive.
    pub async fn start_with_tap(opts: RecordOpts, tap: Option<Box<dyn crate::engine::Tap>>) -> Result<Self, RecorderError> {
        let mut opts = opts;
        // A browser launched here headless gets `--hide-scrollbars` (see `launch_chrome`).
        opts.hidden_scrollbars = opts.cdp_endpoint.is_none() && opts.headless;
        let (chrome, resolved) = match opts.cdp_endpoint {
            Some(ref ep) => (None, resolve_cdp_endpoint(ep, opts.target.as_deref()).await?),
            None => {
                let launch = launch_chrome(&ChromeLaunchOpts {
                    headless: opts.headless,
                    viewport_w: opts.viewport_w,
                    viewport_h: opts.viewport_h,
                    initial_url: Some("about:blank".into()),
                    extra_args: launch_args(&opts),
                    audio_sink: opts.audio_sink.clone(),
                    ..Default::default()
                })
                .await?;
                let targets = launch.page_targets().await.unwrap_or_default();
                let resolved = match pick_page_target(&targets, None)? {
                    Some(page) => ResolvedCdp::PageWs {
                        ws_url: page.web_socket_debugger_url.clone().unwrap_or_default(),
                        target_id: Some(page.id.clone()),
                        url: Some(page.url.clone()),
                        http_base: Some(launch.http_base_url()),
                    },
                    None => ResolvedCdp::BrowserWs {
                        ws_url: launch.browser_ws_url.clone(),
                        http_base: Some(launch.http_base_url()),
                    },
                };
                (Some(launch), resolved)
            }
        };

        let (client, session_id, cdp_ws_url, target_id) = match resolved {
            ResolvedCdp::PageWs { ws_url, target_id, .. } => {
                (CdpClient::connect(&ws_url).await?, None, ws_url, target_id)
            }
            ResolvedCdp::BrowserWs { ws_url, .. } => {
                let c = CdpClient::connect(&ws_url).await?;
                let (sid, tid) = attach_page(&c, opts.target.as_deref()).await?;
                (c, Some(sid), ws_url, Some(tid))
            }
        };

        let started = Instant::now();
        let sink = tap.map(crate::engine::ArchiveSink::with_tap).unwrap_or_default();
        let session = Arc::new(RecordingSession::with_sink(
            WsTransport::new(client, session_id),
            opts.clone(),
            Utc::now().to_rfc3339(),
            move || started.elapsed().as_millis() as u64,
            sink,
        ));
        // The font files are the browser's only when it runs here (launched, not attached).
        if opts.platform_fonts && chrome.is_some() {
            session.enable_platform_fonts(Box::new(crate::platform_fonts::HostFonts::new()));
        }
        session.setup().await?;

        let runner = session.clone();
        let run_task = tokio::spawn(async move { runner.run().await });
        let pumper = session.clone();
        let pump_task = tokio::spawn(async move {
            loop {
                pumper.work_queued().await;
                pumper.pump().await;
            }
        });
        let ticker = session.clone();
        let tick_ms = opts.read_pacing.tick_ms.max(1);
        let tick_task = tokio::spawn(async move {
            let mut every = tokio::time::interval(Duration::from_millis(tick_ms));
            loop {
                every.tick().await;
                ticker.tick().await;
            }
        });
        let recorder = Self {
            session,
            chrome,
            tasks: vec![tick_task, run_task, pump_task],
            cdp_ws_url,
            target_id,
            allow_error_pages: opts.allow_error_pages,
        };

        let mut recorder = recorder;
        recorder.session.begin().await?;
        if !opts.allow_error_pages && let Some(err) = recorder.session.navigation_error().await {
            recorder.abandon().await;
            return Err(RecorderError::NavigationFailed(err));
        }
        // Readiness comes from the remote browser (its first paint of the document, or the
        // end of its loading without one): the first keyframe is due well before this. Not
        // getting one is an error, named, never a silently empty recording or stream.
        let wait = if opts.url.is_some() { 15 } else { 5 };
        let deadline = Instant::now() + Duration::from_secs(wait);
        while Instant::now() < deadline && !recorder.session.has_keyframe().await {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if !recorder.session.has_keyframe().await {
            let stuck = match recorder.session.oldest_cdp_command() {
                Some((method, ms)) => format!("CDP {method} unanswered for {ms} ms"),
                None => "no CDP command outstanding".into(),
            };
            let detail = format!("{stuck}; read: {}", recorder.session.read_debug().await);
            recorder.abandon().await;
            return Err(RecorderError::KeyframeTimeout { secs: wait, detail });
        }
        Ok(recorder)
    }

    /// The first keyframe was captured (the recording is replayable from here on).
    pub async fn has_keyframe(&self) -> bool {
        self.session.has_keyframe().await
    }

    /// The recording session (e.g. to inspect read progress or dispatch input to the page).
    pub fn session(&self) -> Arc<RecordingSession<WsTransport>> {
        self.session.clone()
    }

    pub fn cdp_ws_url(&self) -> &str {
        &self.cdp_ws_url
    }

    /// The recorded page's target id.
    pub fn target_id(&self) -> Option<&str> {
        self.target_id.as_deref()
    }

    pub fn debug_port(&self) -> Option<u16> {
        self.chrome.as_ref().map(|c| c.debug_port)
    }

    /// Adds a named chapter/step marker; returns its timestamp in ms.
    pub async fn mark(
        &self,
        name: &str,
        label: Option<&str>,
        selector: Option<&str>,
        data: Option<Value>,
    ) -> Result<u64, RecorderError> {
        Ok(self.session.mark(name, label, selector, data).await)
    }

    /// Finishes the recording and returns the sanitized archive. A launched Chrome is shut
    /// down; an attached browser and its tab are left open (only our CDP session closes).
    pub async fn stop(self) -> Result<DcastArchive, RecorderError> {
        Ok(self.stop_with_report().await?.0)
    }

    /// Like [`stop`](Self::stop), also returning the stop-time self-check and state-read
    /// statistics.
    pub async fn stop_with_report(mut self) -> Result<(DcastArchive, RecordReport), RecorderError> {
        // Every event the page sent before stop is handled (a CDP round-trip barrier), then the
        // event loop stops; `finish` does a final state read. A browser already gone sends none,
        // and neither does a page blocked by a JS dialog (it answers nothing: its last state
        // read stands, see `finish`).
        if self.session.transport().dialog().0.is_none() {
            let _ = self.session.barrier().await;
        }
        // End on a consistent state: frames mid-navigation get (bounded) time to settle; any
        // still loading are reported, never silently counted.
        let settle = Instant::now() + Duration::from_secs(3);
        while self.session.loading_frames().await > 0 && Instant::now() < settle {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let frames_loading_at_stop = self.session.loading_frames().await;
        for t in self.tasks.drain(..) {
            t.abort();
        }
        let nav_error = self.session.navigation_error().await;
        if let Some(err) = nav_error.filter(|_| !self.allow_error_pages) {
            self.abandon().await;
            return Err(RecorderError::NavigationFailed(err));
        }
        let pending = self.session.finish().await;
        if !pending.document().events.iter().any(|e| matches!(e.payload, domcast_format::EventPayload::Kf(_))) {
            self.session.transport().client().close();
            if let Some(chrome) = self.chrome.take() {
                chrome.shutdown().await;
            }
            return Err(RecorderError::NoKeyframe);
        }
        let report = RecordReport {
            frames_loading_at_stop,
            self_check: pending.self_check.clone(),
            reads: self.session.read_stats().await,
            final_frame: pending.final_frame.clone(),
            unresolved: Vec::new(),
            lost: pending.lost_assets(),
            tile_cpu_us: self.session.tile_cpu_us().await,
        };
        if let Some(check) = &report.self_check
            && !check.ok
        {
            eprintln!(
                "domcast: warning: replay drifted from the page ({} vs {} nodes, text match: {}); appended a corrective keyframe",
                check.replayed_nodes, check.expected_nodes, check.text_match
            );
        }
        let unresolved = pending.missing_urls();
        let archive = pending.finalize()?;
        let report = RecordReport { unresolved, ..report };

        self.session.transport().client().close();
        if let Some(chrome) = self.chrome.take() {
            chrome.shutdown().await;
        }
        Ok((archive, report))
    }
}

impl Drop for CdpRecorder {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

/// Browser-level socket: attach (flattened) to the matching page, or create one only when the
/// browser has no page at all.
async fn attach_page(c: &CdpClient, want: Option<&str>) -> Result<(String, String), RecorderError> {
    let res = c.call("Target.getTargets", json!({})).await?;
    let targets: Vec<crate::chrome::TargetInfo> = res
        .get("targetInfos")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .map(|t| crate::chrome::TargetInfo {
            id: t.get("targetId").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            target_type: t.get("type").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            title: t.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            url: t.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            // Attachable through the browser socket.
            web_socket_debugger_url: Some(String::new()),
        })
        .collect();
    let target_id = match pick_page_target(&targets, want)? {
        Some(t) => t.id.clone(),
        None => c
            .call("Target.createTarget", json!({ "url": "about:blank" }))
            .await?
            .get("targetId")
            .and_then(|v| v.as_str())
            .ok_or_else(|| RecorderError::Other("failed to create page target".into()))?
            .to_string(),
    };
    let attached = c
        .call("Target.attachToTarget", json!({ "targetId": target_id, "flatten": true }))
        .await?;
    let sid = attached
        .get("sessionId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| RecorderError::Other("Target.attachToTarget returned no sessionId".into()))?
        .to_string();
    Ok((sid, target_id))
}

/// Flags for a browser the recorder launches. A device pixel ratio other than 1 is the
/// browser's own (`--force-device-scale-factor`), not only emulated: under emulation alone
/// Chrome now and then composites a frame at DPR 1 into the DPR-2 surface, and every capture
/// of it (the tiles' screenshots, anyone's) shows the page at half size.
fn launch_args(opts: &RecordOpts) -> Vec<String> {
    let mut args = Vec::new();
    if !opts.smooth_scroll {
        args.push("--disable-smooth-scrolling".into());
    }
    if opts.dpr != 1.0 {
        args.push(format!("--force-device-scale-factor={}", opts.dpr));
    }
    args
}
