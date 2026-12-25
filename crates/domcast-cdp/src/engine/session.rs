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

/// A CDP command in [`RecordingSession`]'s in-flight list while it waits for its answer (also
/// when its wait is abandoned).
struct InFlight<'a> {
    list: &'a Mutex<std::collections::BTreeMap<u64, (String, u64)>>,
    n: u64,
}

impl<'a> InFlight<'a> {
    fn new(list: &'a Mutex<std::collections::BTreeMap<u64, (String, u64)>>, n: u64, method: &str, at: u64) -> Self {
        list.lock().unwrap_or_else(|e| e.into_inner()).insert(n, (method.to_string(), at));
        Self { list, n }
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.list.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.n);
    }
}

/// Sheet reads [`RecordingSession::pump`] has in flight at once.
const SHEET_READS_AT_ONCE: usize = 16;
/// Resource loads it has in flight at once (what a browser opens to one host).
const LOADS_AT_ONCE: usize = 6;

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
    /// Resources asked of the browser's loader again, next to the reads above.
    loads: Mutex<std::collections::VecDeque<CdpCommand>>,
    /// CDP commands sent and not answered yet: (method, sent at), by send order.
    in_flight: Mutex<std::collections::BTreeMap<u64, (String, u64)>>,
    sends: std::sync::atomic::AtomicU64,
    /// Wakes the host's [`Self::work_queued`] when a read is queued for [`Self::pump`].
    pump_waker: Mutex<Option<std::task::Waker>>,
    /// Wakes the tick's chain when a top-level commit replaced the document it reads.
    commit_waker: Mutex<Option<std::task::Waker>>,
    /// Diagnostics: (window start, events, engine ms, events by method) of the current 200 ms.
    burst: Mutex<(f64, u32, f64, std::collections::HashMap<String, u32>)>,
}

impl<T: CdpTransport> RecordingSession<T, ArchiveSink> {
    /// Session recording into an [`ArchiveSink`] (the `.dcast` file writer).
    pub fn new(transport: T, opts: RecordOpts, created_at: impl Into<String>, clock: impl Clock + 'static) -> Self {
        Self::with_sink(transport, opts, created_at, clock, ArchiveSink::new())
    }

    /// Ends the recording and returns the archive to pack.
    pub async fn finish(&self) -> PendingArchive {
        self.end().await;
        let mut engine = self.engine();
        let lost = engine.lost().clone();
        let mut pending = engine.sink_mut().take().expect("ArchiveSink receives on_end from RecorderEngine::end");
        pending.lost = lost;
        pending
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
            loads: Mutex::new(std::collections::VecDeque::new()),
            in_flight: Mutex::new(Default::default()),
            sends: Default::default(),
            pump_waker: Mutex::new(None),
            commit_waker: Mutex::new(None),
            burst: Mutex::new(Default::default()),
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
        let (cmds, wait, took) = {
            let t0 = super::trace_clock();
            let mut engine = self.engine();
            let t1 = super::trace_clock();
            let doc = engine.doc_gen();
            let cmds = engine.handle_event_from(ev.session.as_deref(), &ev.method, &ev.params, now);
            if engine.doc_gen() != doc
                && let Some(w) = self.commit_waker.lock().unwrap_or_else(|e| e.into_inner()).take()
            {
                w.wake();
            }
            (cmds, t1 - t0, super::trace_clock() - t1)
        };
        if took >= 5.0 || wait >= 5.0 {
            super::trace(|| serde_json::json!({ "ev": "engev", "m": ev.method, "ms": took.round(), "wait": wait.round() }));
        }
        if super::trace_on() {
            // Diagnostics: event bursts (many events, each too short to trace on its own).
            let mut b = self.burst.lock().unwrap_or_else(|e| e.into_inner());
            let now = super::trace_clock();
            if now - b.0 >= 200.0 {
                if b.1 >= 50 {
                    let top: Vec<(String, u32)> = { let mut v: Vec<_> = b.3.drain().collect(); v.sort_by_key(|e| std::cmp::Reverse(e.1)); v.truncate(3); v };
                    let (n, ms) = (b.1, b.2);
                    super::trace(|| serde_json::json!({ "ev": "burst", "n": n, "ms": ms.round(), "top": top }));
                }
                *b = (now, 0, 0.0, Default::default());
            }
            b.1 += 1;
            b.2 += took + wait;
            *b.3.entry(ev.method.clone()).or_insert(0) += 1;
        }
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
        // Resource loads may wait on a server, so they run beside the reads: a read queued
        // while they do starts at once.
        let mut loading = None;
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
                if loading.is_none() {
                    let loads: Vec<_> = self.loads.lock().unwrap_or_else(|e| e.into_inner()).iter().take(LOADS_AT_ONCE).cloned().collect();
                    let k = loads.len();
                    if k == 0 {
                        break;
                    }
                    loading = Some((k, Box::pin(futures_util::future::join_all(loads.into_iter().map(|cmd| self.execute(vec![cmd]))))));
                }
                let Some((k, run)) = loading.as_mut() else { break };
                if let futures_util::future::Either::Left(_) = futures_util::future::select(run, Box::pin(self.queued(false))).await {
                    self.loads.lock().unwrap_or_else(|e| e.into_inner()).drain(..*k);
                    n += *k;
                    loading = None;
                }
                continue;
            }
            let k = batch.len();
            // What a read asks for next is queued in its turn (a resource sweep's many reads
            // wait behind any sheet read).
            let asset = !batch[0].is_sheet_read();
            futures_util::future::join_all(batch.into_iter().map(|cmd| self.run_chain(vec![cmd], false, asset, false))).await;
            queue.lock().unwrap_or_else(|e| e.into_inner()).drain(..k);
            n += k;
        }
        n
    }

    /// Resolves once [`Self::pump`] has work: a notification from the queueing side, not a poll.
    /// The host's pump loop is `loop { work_queued().await; pump().await; }`.
    pub fn work_queued(&self) -> impl std::future::Future<Output = ()> + '_ {
        self.queued(true)
    }

    /// Resolves once a sheet or asset read is queued, or (`loads`) a resource load.
    fn queued(&self, loads: bool) -> impl std::future::Future<Output = ()> + '_ {
        std::future::poll_fn(move |cx| {
            // Registered before the check: a read queued in between still wakes this task.
            *self.pump_waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(cx.waker().clone());
            let empty = self.sheets.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
                && self.background.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
                && (!loads || self.loads.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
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
        } else if cmd.is_resource_load() {
            self.loads.lock().unwrap_or_else(|e| e.into_inner()).push_back(cmd);
        } else {
            return Some(cmd);
        }
        if let Some(w) = self.pump_waker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            w.wake();
        }
        None
    }

    /// [`Self::defer`] for each; returns the ones to run here.
    fn defer_all(&self, cmds: Vec<CdpCommand>) -> Vec<CdpCommand> {
        cmds.into_iter().filter_map(|c| self.defer(c)).collect()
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
        let (cmds, wait, took) = {
            let t0 = super::trace_clock();
            let mut engine = self.engine();
            let t1 = super::trace_clock();
            let cmds = engine.tick(now);
            (cmds, t1 - t0, super::trace_clock() - t1)
        };
        if took >= 5.0 || wait >= 5.0 {
            super::trace(|| serde_json::json!({ "ev": "engtick", "ms": took.round(), "wait": wait.round() }));
        }
        let cmds = self.defer_all(cmds);
        let _ = self.run_chain(cmds, true, true, true).await;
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

    /// Resolves once a top-level commit replaced document generation `doc` (the engine handled
    /// it), or a JS dialog the engine does not know yet blocks the page. Only the tick's chain
    /// waits on it (one at a time).
    async fn superseded(&self, doc: u64) {
        let dialog = async {
            if self.engine().dialog().is_some() {
                std::future::pending::<()>().await;
            }
            self.transport.dialog_opened().await
        };
        let commit = std::future::poll_fn(move |cx| {
            *self.commit_waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(cx.waker().clone());
            if self.engine().doc_gen() != doc { std::task::Poll::Ready(()) } else { std::task::Poll::Pending }
        });
        futures_util::future::select(commit, Box::pin(dialog)).await;
    }

    /// `ordered`: results are fed back only after every event that preceded them on the wire
    /// was handled (state reads then see the changes reported before them). Only for callers
    /// other than the event loop itself, while it runs. `defer`: sheet and asset byte reads
    /// (and such follow-ups) go to [`Self::pump`] (the event loop and the tick). `abandon`: the
    /// chain reads the current document (the tick's): once a top-level commit replaces it, its
    /// reads are abandoned, in flight or queued (their answers are ignored), so the new
    /// document's reads never wait on the old one's. So they are when a JS dialog opens: they
    /// would be answered only once it closes, partly with what the page did after it, and the
    /// next tick is what records, shows and (if asked) answers the dialog, whose close asks for
    /// a new read.
    async fn run_cmds(&self, cmds: Vec<CdpCommand>, ordered: bool, defer: bool) -> Result<(), SessionError> {
        let cmds = if defer { self.defer_all(cmds) } else { cmds };
        self.run_chain(cmds, ordered, defer, false).await
    }

    /// Runs `cmds` themselves; `defer` is about what they ask for next.
    async fn run_chain(&self, cmds: Vec<CdpCommand>, ordered: bool, defer: bool, abandon: bool) -> Result<(), SessionError> {
        let doc = abandon.then(|| self.engine().doc_gen());
        let mut abandoned = false;
        // Each command with its answer once it came (a pipelined batch answers ahead).
        type Answer = Option<(Result<Value, TransportError>, u64)>;
        let mut queue: std::collections::VecDeque<(CdpCommand, Answer)> = cmds.into_iter().map(|c| (c, None)).collect();
        while let Some((cmd, answer)) = queue.pop_front() {
            if let Some(g) = doc
                && cmd.reads_document()
                && (abandoned || self.engine().doc_gen() != g)
            {
                abandoned = true;
                continue;
            }
            let (res, took) = match answer {
                Some(a) => a,
                None => {
                    // The batch: this command and the pipelined ones queued right after it.
                    let mut batch = vec![cmd];
                    if batch[0].pipelined {
                        while queue.front().is_some_and(|(c, a)| c.pipelined && a.is_none()) {
                            batch.push(queue.pop_front().expect("checked").0);
                        }
                    }
                    let sent_at = self.now_ms();
                    let sends = batch.iter().map(|cmd| async move {
                        let _sent = InFlight::new(&self.in_flight, self.sends.fetch_add(1, std::sync::atomic::Ordering::Relaxed), &cmd.method, sent_at);
                        let res = if ordered {
                            self.transport.send_ordered(cmd.session.as_deref(), &cmd.method, cmd.params.clone()).await
                        } else {
                            self.transport.send(cmd.session.as_deref(), &cmd.method, cmd.params.clone()).await
                        };
                        (res, self.now_ms().saturating_sub(sent_at))
                    });
                    let all = futures_util::future::join_all(sends);
                    let answers = match doc {
                        Some(g) => match futures_util::future::select(Box::pin(all), Box::pin(self.superseded(g))).await {
                            futures_util::future::Either::Left((a, _)) => Some(a),
                            futures_util::future::Either::Right(_) => None,
                        },
                        None => Some(all.await),
                    };
                    let Some(answers) = answers else {
                        // Their answers would describe a dead document (or wait on a dialog):
                        // dropped in flight.
                        abandoned = true;
                        continue;
                    };
                    for (c, a) in batch.into_iter().zip(answers).rev() {
                        queue.push_front((c, Some(a)));
                    }
                    continue;
                }
            };
            if took >= 10 {
                // Diagnostics: a CDP command that held this command queue.
                super::trace(|| serde_json::json!({ "ev": "cdp", "m": cmd.method, "child": cmd.session.is_some(), "ms": took, "ok": res.is_ok() }));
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
            let method = super::trace_on().then(|| cmd.method.clone());
            let (more, wait, took) = {
                let t0 = super::trace_clock();
                let mut engine = self.engine();
                let t1 = super::trace_clock();
                let more = engine.handle_response(cmd.followup, res.as_ref().map_err(|_| ()), now);
                (more, t1 - t0, super::trace_clock() - t1)
            };
            if let Some(m) = method {
                // Diagnostics: engine (and sink) time spent on one response, and the wait for the
                // engine before it.
                if took >= 5.0 || wait >= 5.0 {
                    super::trace(|| serde_json::json!({ "ev": "eng", "m": m, "ms": took.round(), "wait": wait.round() }));
                }
            }
            let more = if defer { self.defer_all(more) } else { more };
            for c in more.into_iter().rev() {
                queue.push_front((c, None));
            }
        }
        if abandoned {
            let now = self.now_ms();
            self.engine().abandon_reads(now);
        }
        Ok(())
    }
}
