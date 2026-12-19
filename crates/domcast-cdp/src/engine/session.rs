use super::core::{CdpCommand, RecordOpts, RecorderEngine};
use super::sink::{ArchiveSink, EventSink, PendingArchive};
use super::transport::{CdpTransport, Clock, TransportError, TransportEvent};
use std::sync::{Mutex, MutexGuard};
use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("required CDP command '{method}' failed: {source}")]
    Command {
        method: String,
        #[source]
        source: TransportError,
    },
}

/// Sheet reads [`RecordingSession::pump`] has in flight at once.
const SHEET_READS_AT_ONCE: usize = 16;

/// Runtime-agnostic async driver: owns a [`CdpTransport`] and a [`RecorderEngine`], sends the
/// engine's commands and feeds results and events back. No timers or spawning: the host calls
/// [`run`](Self::run) (or [`handle_event`](Self::handle_event) per event),
/// [`tick`](Self::tick) every ~100-250 ms and [`pump`](Self::pump) whenever
/// [`work_queued`](Self::work_queued) resolves.
pub struct RecordingSession<T: CdpTransport, S: EventSink = ArchiveSink> {
    transport: T,
    engine: Mutex<RecorderEngine<S>>,
    clock: Box<dyn Clock>,
    /// Sheet text reads, then asset byte reads (response bodies, resource contents): they read
    /// no tree state, so they run off the event loop and the tick ([`Self::pump`]) and never
    /// delay a state read. Sheets go first: readiness waits on them, never on asset bytes.
    sheets: Mutex<std::collections::VecDeque<CdpCommand>>,
    background: Mutex<std::collections::VecDeque<CdpCommand>>,
    /// CDP commands sent and not answered yet: (method, sent at), by send order.
    in_flight: Mutex<std::collections::BTreeMap<u64, (String, u64)>>,
    sends: std::sync::atomic::AtomicU64,
    /// Wakes the host's [`Self::work_queued`] when a read is queued for [`Self::pump`].
    pump_waker: Mutex<Option<std::task::Waker>>,
}

impl<T: CdpTransport> RecordingSession<T, ArchiveSink> {
    /// Session recording into an [`ArchiveSink`] (the `.dcast` file writer).
    pub fn new(transport: T, opts: RecordOpts, created_at: impl Into<String>, clock: impl Clock + 'static) -> Self {
        Self::with_sink(transport, opts, created_at, clock, ArchiveSink::new())
    }

    /// Ends the recording and returns the archive to pack.
    pub async fn finish(&self) -> PendingArchive {
        self.end().await;
        self.engine()
            .sink_mut()
            .take()
            .expect("ArchiveSink receives on_end from RecorderEngine::end")
    }
}

impl<T: CdpTransport, S: EventSink> RecordingSession<T, S> {
    pub fn with_sink(transport: T, opts: RecordOpts, created_at: impl Into<String>, clock: impl Clock + 'static, sink: S) -> Self {
        Self {
            transport,
            engine: Mutex::new(RecorderEngine::with_sink(opts, created_at, sink)),
            clock: Box::new(clock),
            sheets: Mutex::new(std::collections::VecDeque::new()),
            background: Mutex::new(std::collections::VecDeque::new()),
            in_flight: Mutex::new(Default::default()),
            sends: Default::default(),
            pump_waker: Mutex::new(None),
        }
    }

    /// The engine. Held only for synchronous engine calls, never across an await, so a plain
    /// (blocking, starvation-free) mutex: an async mutex let a burst of page events starve the
    /// task that drives state reads. (feat/stream-feel 19c3a53)
    fn engine(&self) -> MutexGuard<'_, RecorderEngine<S>> {
        self.engine.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Packs the platform fonts the page's text is rendered with (see
    /// [`RecorderEngine::enable_platform_fonts`]).
    pub fn enable_platform_fonts(&self, files: Box<dyn super::FontFiles>) {
        self.engine().enable_platform_fonts(files);
    }

    /// Runs `f` on the sink (e.g. to read a live sink's state).
    pub async fn with_sink_mut<R>(&self, f: impl FnOnce(&mut S) -> R) -> R {
        f(self.engine().sink_mut())
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    /// Enables domains, installs the interaction reporter and snapshots the document.
    pub async fn setup(&self) -> Result<(), SessionError> {
        let cmds = self.engine().setup_commands();
        self.execute(cmds).await
    }

    /// Navigates to `opts.url` if set.
    pub async fn begin(&self) -> Result<(), SessionError> {
        let cmds = self.engine().start_commands();
        self.execute(cmds).await
    }

    /// Processes events until the transport closes.
    pub async fn run(&self) {
        while let Some(ev) = self.transport.next_event().await {
            self.handle_event(ev).await;
        }
    }

    /// Feeds one page event (for push-style transports such as `chrome.debugger.onEvent`).
    pub async fn handle_event(&self, ev: TransportEvent) {
        let now = self.now_ms();
        let cmds = self.engine().handle_event_from(ev.session.as_deref(), &ev.method, &ev.params, now);
        let _ = self.run_cmds(cmds, false, true).await;
    }

    /// Runs queued sheet and asset byte reads; returns how many ran. Call it from its own loop
    /// (natively a task), so the event loop stays as current as the wire and the tick only
    /// waits on state reads.
    pub async fn pump(&self) -> usize {
        let mut n = 0;
        // A command leaves its queue only once handled: one interrupted (e.g. the host stops
        // this loop) is run again by `end`, so no read is lost. Queues only grow at the back.
        // Sheet reads go out up to `SHEET_READS_AT_ONCE` at a time (CDP pipelines them; each
        // ends in its response or error): a new document's first keyframe waits for its
        // sheets' first reads, and one round trip each took seconds on a page with 100 sheets.
        loop {
            let (queue, batch) = {
                let sheets = self.sheets.lock().unwrap_or_else(|e| e.into_inner());
                if sheets.is_empty() {
                    (&self.background, self.background.lock().unwrap_or_else(|e| e.into_inner()).front().cloned().into_iter().collect::<Vec<_>>())
                } else {
                    (&self.sheets, sheets.iter().take(SHEET_READS_AT_ONCE).cloned().collect())
                }
            };
            if batch.is_empty() {
                break;
            }
            let k = batch.len();
            futures_util::future::join_all(batch.into_iter().map(|cmd| self.execute(vec![cmd]))).await;
            queue.lock().unwrap_or_else(|e| e.into_inner()).drain(..k);
            n += k;
        }
        n
    }

    /// Resolves once [`Self::pump`] has work: a notification from the queueing side, not a poll.
    /// The host's pump loop is `loop { work_queued().await; pump().await; }`.
    pub fn work_queued(&self) -> impl std::future::Future<Output = ()> + '_ {
        std::future::poll_fn(move |cx| {
            // Registered before the check: a read queued in between still wakes this task.
            *self.pump_waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(cx.waker().clone());
            let empty = self.sheets.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
                && self.background.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
            if empty { std::task::Poll::Pending } else { std::task::Poll::Ready(()) }
        })
    }

    /// Resolves once every event the browser sent before this call was handled by the event
    /// loop: a no-op command's response comes after every earlier event on the connection (a
    /// CDP round-trip barrier; see [`CdpTransport::send_ordered`]). Fails if the browser is gone,
    /// when no further event can arrive either.
    pub async fn barrier(&self) -> Result<(), TransportError> {
        self.transport.send_ordered(None, "Page.getFrameTree", Value::Object(Default::default())).await.map(|_| ())
    }

    /// Queues `cmd` for [`Self::pump`] if it reads no tree state; otherwise hands it back.
    fn defer(&self, cmd: CdpCommand) -> Option<CdpCommand> {
        if cmd.is_sheet_read() {
            self.sheets.lock().unwrap_or_else(|e| e.into_inner()).push_back(cmd);
        } else if cmd.is_asset_read() {
            self.background.lock().unwrap_or_else(|e| e.into_inner()).push_back(cmd);
        } else {
            return Some(cmd);
        }
        if let Some(w) = self.pump_waker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            w.wake();
        }
        None
    }

    pub async fn tick(&self) {
        let now = self.now_ms();
        let (open, closed) = self.transport.dialog();
        let answer = {
            let mut e = self.engine();
            e.set_dialog(open.as_ref(), closed.as_ref(), now);
            open.as_ref().filter(|_| e.answers_dialogs()).map(|d| matches!(d.get("type").and_then(|t| t.as_str()), Some("alert" | "beforeunload")))
        };
        if let Some(accept) = answer {
            let _ = self.transport.send(None, "Page.handleJavaScriptDialog", serde_json::json!({ "accept": accept })).await;
        }
        let cmds = self.engine().tick(now);
        let _ = self.run_cmds(cmds, true, true).await;
    }

    /// See [`RecorderEngine::set_reads_paused`]. Resuming also asks for a read.
    pub async fn set_reads_paused(&self, paused: bool) {
        let now = self.now_ms();
        self.engine().set_reads_paused(paused, now);
        if !paused {
            self.request_read().await;
        }
    }

    /// The oldest CDP command still waiting for its answer, and for how long (ms).
    pub fn oldest_cdp_command(&self) -> Option<(String, u64)> {
        let now = self.now_ms();
        self.in_flight.lock().unwrap_or_else(|e| e.into_inner()).values().next().map(|(m, at)| (m.clone(), now.saturating_sub(*at)))
    }

    /// Where the reads stand, for diagnostics.
    pub async fn read_debug(&self) -> Value {
        let now = self.now_ms();
        self.engine().read_debug(now)
    }

    /// The read in flight (kind, index, age in ms), for diagnostics.
    pub async fn read_in_flight_info(&self) -> Option<(&'static str, u64, u64)> {
        let now = self.now_ms();
        self.engine().read_in_flight_info().map(|(k, i, s)| (k, i, now.saturating_sub(s)))
    }

    /// Asks for a state read at the next tick (see [`RecorderEngine::request_read`]).
    pub async fn request_read(&self) {
        self.engine().request_read();
    }

    pub async fn read_stats(&self) -> super::core::ReadStats {
        self.engine().read_stats().clone()
    }

    pub async fn loading_frames(&self) -> usize {
        self.engine().loading_frames()
    }

    pub async fn navigation_error(&self) -> Option<String> {
        self.engine().navigation_error().map(|s| s.to_string())
    }

    /// The top frame's isolated world (see [`RecorderEngine::isolated_context`]).
    pub async fn isolated_context(&self) -> Option<i64> {
        self.engine().isolated_context()
    }

    pub async fn read_in_flight(&self) -> bool {
        self.engine().read_in_flight()
    }

    /// Host CPU time spent on pixel tiles, in microseconds.
    pub async fn tile_cpu_us(&self) -> u64 {
        self.engine().tile_cpu_us()
    }

    /// The page's `backendNodeId` of a `.dcast` node id (`None` if the node is unknown or lives
    /// in an out-of-process frame), for addressing a recorded node over CDP.
    pub fn page_backend(&self, id: u32) -> Option<u64> {
        match self.engine().node_backend(id)? {
            (None, b) => Some(b),
            (Some(_), _) => None,
        }
    }

    pub async fn has_keyframe(&self) -> bool {
        self.engine().has_keyframe()
    }

    /// The JS dialog the engine knows is open (see [`RecorderEngine::dialog`]): reads hold
    /// while it is.
    pub fn dialog(&self) -> Option<Value> {
        self.engine().dialog()
    }

    /// Resizes the page's emulated viewport and records it (`vp` event).
    pub async fn set_viewport(&self, w: u32, h: u32) {
        let now = self.now_ms();
        let cmd = self.engine().set_viewport(w, h, now);
        let _ = self.execute_with(vec![cmd], true).await;
    }

    /// Host-captured sound (see [`RecorderEngine::audio`]); `start_ms` on this session's clock.
    pub fn audio(&self, start_ms: u64, packets: Vec<u8>, sr: u32, ch: u32, d_ms: u32, f_ms: u32) {
        self.engine().audio(start_ms, packets, sr, ch, d_ms, f_ms);
    }

    /// Adds a marker; returns its timeline timestamp (ms since the first keyframe).
    pub async fn mark(&self, name: &str, label: Option<&str>, selector: Option<&str>, data: Option<Value>) -> u64 {
        let now = self.now_ms();
        let (t, cmd) = self.engine().mark(name, label, selector, data, now);
        let _ = self.execute_with(cmd.into_iter().collect(), true).await;
        self.engine().timeline_ms(t)
    }

    /// Collects cached resources and fetch hints, then ends the stream (`EventSink::on_end`).
    /// Stop calling `run`/`tick` first.
    pub async fn end(&self) {
        // The dialog as the transport saw it last (it may have opened after the last tick): a
        // page blocked by one answers nothing, so neither the queued sheet and byte reads nor a
        // final state read are sent (the last read stands; see `finalize_commands`).
        let (open, closed) = self.transport.dialog();
        let now = self.now_ms();
        let blocked = {
            let mut e = self.engine();
            e.set_dialog(open.as_ref(), closed.as_ref(), now);
            e.dialog().is_some()
        };
        if !blocked {
            self.pump().await;
        }
        let now = self.now_ms();
        let cmds = self.engine().finalize_commands(now);
        let _ = self.execute(cmds).await;
        let now = self.now_ms();
        self.engine().end(now);
    }

    /// Sends commands depth-first, feeding each result back and queueing follow-ups.
    async fn execute(&self, cmds: Vec<CdpCommand>) -> Result<(), SessionError> {
        self.run_cmds(cmds, false, false).await
    }

    async fn execute_with(&self, cmds: Vec<CdpCommand>, ordered: bool) -> Result<(), SessionError> {
        self.run_cmds(cmds, ordered, false).await
    }

    /// `ordered`: results are fed back only after every event that preceded them on the wire
    /// was handled (state reads then see the changes reported before them). Only for callers
    /// other than the event loop itself, while it runs. `defer`: sheet and asset byte reads
    /// (and such follow-ups) go to [`Self::pump`] (the event loop and the tick).
    async fn run_cmds(&self, cmds: Vec<CdpCommand>, ordered: bool, defer: bool) -> Result<(), SessionError> {
        let cmds = if defer { cmds.into_iter().filter_map(|c| self.defer(c)).collect() } else { cmds };
        let mut queue: std::collections::VecDeque<CdpCommand> = cmds.into();
        while let Some(cmd) = queue.pop_front() {
            let sent_at = self.now_ms();
            let n = self.sends.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.in_flight.lock().unwrap_or_else(|e| e.into_inner()).insert(n, (cmd.method.clone(), sent_at));
            let res = if ordered {
                self.transport.send_ordered(cmd.session.as_deref(), &cmd.method, cmd.params).await
            } else {
                self.transport.send(cmd.session.as_deref(), &cmd.method, cmd.params).await
            };
            self.in_flight.lock().unwrap_or_else(|e| e.into_inner()).remove(&n);
            let took = self.now_ms().saturating_sub(sent_at);
            if took > 1000 && std::env::var_os("DOMCAST_ENGINE_TRACE").is_some() {
                // Diagnostics: a CDP command that held this command queue for over a second.
                eprintln!(
                    "{}",
                    serde_json::json!({ "ev": "slow_cdp", "method": cmd.method, "session": cmd.session, "ms": took, "ok": res.is_ok() })
                );
            }
            if cmd.required
                && let Err(e) = &res
            {
                return Err(SessionError::Command {
                    method: cmd.method,
                    source: e.clone(),
                });
            }
            let now = self.now_ms();
            let more = self.engine().handle_response(cmd.followup, res.as_ref().map_err(|_| ()), now);
            let more: Vec<CdpCommand> = if defer { more.into_iter().filter_map(|c| self.defer(c)).collect() } else { more };
            for c in more.into_iter().rev() {
                queue.push_front(c);
            }
        }
        Ok(())
    }
}
