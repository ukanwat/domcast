use super::core::{CdpCommand, RecordOpts, RecorderEngine};
use super::sink::{ArchiveSink, EventSink, PendingArchive};
use super::transport::{CdpTransport, Clock, TransportError, TransportEvent};
use futures_util::lock::Mutex;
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

/// Runtime-agnostic async driver: owns a [`CdpTransport`] and a [`RecorderEngine`], sends the
/// engine's commands and feeds results and events back. No timers or spawning: the host calls
/// [`run`](Self::run) (or [`handle_event`](Self::handle_event) per event) and
/// [`tick`](Self::tick) every ~100-250 ms.
pub struct RecordingSession<T: CdpTransport, S: EventSink = ArchiveSink> {
    transport: T,
    engine: Mutex<RecorderEngine<S>>,
    clock: Box<dyn Clock>,
}

impl<T: CdpTransport> RecordingSession<T, ArchiveSink> {
    /// Session recording into an [`ArchiveSink`] (the `.dcast` file writer).
    pub fn new(transport: T, opts: RecordOpts, created_at: impl Into<String>, clock: impl Clock + 'static) -> Self {
        Self::with_sink(transport, opts, created_at, clock, ArchiveSink::new())
    }

    /// Ends the recording and returns the archive to pack.
    pub async fn finish(&self) -> PendingArchive {
        self.end().await;
        self.engine
            .lock()
            .await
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
        }
    }

    /// Runs `f` on the sink (e.g. to read a live sink's state).
    pub async fn with_sink_mut<R>(&self, f: impl FnOnce(&mut S) -> R) -> R {
        f(self.engine.lock().await.sink_mut())
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    /// Enables domains, installs the interaction reporter and snapshots the document.
    pub async fn setup(&self) -> Result<(), SessionError> {
        let cmds = self.engine.lock().await.setup_commands();
        self.execute(cmds).await
    }

    /// Navigates to `opts.url` if set.
    pub async fn begin(&self) -> Result<(), SessionError> {
        let cmds = self.engine.lock().await.start_commands();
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
        let cmds = self.engine.lock().await.handle_event_from(ev.session.as_deref(), &ev.method, &ev.params, now);
        let _ = self.execute(cmds).await;
    }

    pub async fn tick(&self) {
        let now = self.now_ms();
        let cmds = self.engine.lock().await.tick(now);
        let _ = self.execute_with(cmds, true).await;
    }

    pub async fn read_stats(&self) -> super::core::ReadStats {
        self.engine.lock().await.read_stats().clone()
    }

    pub async fn loading_frames(&self) -> usize {
        self.engine.lock().await.loading_frames()
    }

    pub async fn navigation_error(&self) -> Option<String> {
        self.engine.lock().await.navigation_error().map(|s| s.to_string())
    }

    /// Host CPU time spent on pixel tiles, in microseconds.
    pub async fn tile_cpu_us(&self) -> u64 {
        self.engine.lock().await.tile_cpu_us()
    }

    pub async fn has_keyframe(&self) -> bool {
        self.engine.lock().await.has_keyframe()
    }

    /// Adds a marker; returns its timeline timestamp (ms since the first keyframe).
    pub async fn mark(&self, name: &str, label: Option<&str>, selector: Option<&str>, data: Option<Value>) -> u64 {
        let now = self.now_ms();
        let (t, cmd) = self.engine.lock().await.mark(name, label, selector, data, now);
        let _ = self.execute_with(cmd.into_iter().collect(), true).await;
        self.engine.lock().await.timeline_ms(t)
    }

    /// Collects cached resources and fetch hints, then ends the stream (`EventSink::on_end`).
    /// Stop calling `run`/`tick` first.
    pub async fn end(&self) {
        let cmds = self.engine.lock().await.finalize_commands();
        let _ = self.execute(cmds).await;
        let now = self.now_ms();
        self.engine.lock().await.end(now);
    }

    /// Sends commands depth-first, feeding each result back and queueing follow-ups.
    async fn execute(&self, cmds: Vec<CdpCommand>) -> Result<(), SessionError> {
        self.execute_with(cmds, false).await
    }

    /// `ordered`: results are fed back only after every event that preceded them on the wire
    /// was handled (state reads then see the changes reported before them). Only for callers
    /// other than the event loop itself, while it runs.
    async fn execute_with(&self, cmds: Vec<CdpCommand>, ordered: bool) -> Result<(), SessionError> {
        let mut queue: std::collections::VecDeque<CdpCommand> = cmds.into();
        while let Some(cmd) = queue.pop_front() {
            let res = if ordered {
                self.transport.send_ordered(cmd.session.as_deref(), &cmd.method, cmd.params).await
            } else {
                self.transport.send(cmd.session.as_deref(), &cmd.method, cmd.params).await
            };
            if cmd.required
                && let Err(e) = &res
            {
                return Err(SessionError::Command {
                    method: cmd.method,
                    source: e.clone(),
                });
            }
            let now = self.now_ms();
            let more = self
                .engine
                .lock()
                .await
                .handle_response(cmd.followup, res.as_ref().map_err(|_| ()), now);
            for c in more.into_iter().rev() {
                queue.push_front(c);
            }
        }
        Ok(())
    }
}
