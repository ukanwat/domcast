use super::core::{CdpCommand, PendingArchive, RecordOpts, RecorderEngine};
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
pub struct RecordingSession<T: CdpTransport> {
    transport: T,
    engine: Mutex<RecorderEngine>,
    clock: Box<dyn Clock>,
}

impl<T: CdpTransport> RecordingSession<T> {
    pub fn new(transport: T, opts: RecordOpts, created_at: impl Into<String>, clock: impl Clock + 'static) -> Self {
        Self {
            transport,
            engine: Mutex::new(RecorderEngine::new(opts, created_at)),
            clock: Box::new(clock),
        }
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
        let cmds = self.engine.lock().await.handle_event(&ev.method, &ev.params, now);
        let _ = self.execute(cmds).await;
    }

    pub async fn tick(&self) {
        let now = self.now_ms();
        let cmds = self.engine.lock().await.tick(now);
        let _ = self.execute(cmds).await;
    }

    pub async fn has_keyframe(&self) -> bool {
        self.engine.lock().await.has_keyframe()
    }

    /// Adds a marker; returns its timestamp (ms since recording start).
    pub async fn mark(&self, name: &str, label: Option<&str>, selector: Option<&str>, data: Option<Value>) -> u64 {
        let now = self.now_ms();
        let (t, cmd) = self.engine.lock().await.mark(name, label, selector, data, now);
        let _ = self.execute(cmd.into_iter().collect()).await;
        t
    }

    /// Collects resources/cookies and builds the document. Stop calling `run`/`tick` first.
    pub async fn finish(&self) -> PendingArchive {
        let cmds = self.engine.lock().await.finalize_commands();
        let _ = self.execute(cmds).await;
        let now = self.now_ms();
        self.engine.lock().await.build(now)
    }

    /// Sends commands depth-first, feeding each result back and queueing follow-ups.
    async fn execute(&self, cmds: Vec<CdpCommand>) -> Result<(), SessionError> {
        let mut queue: std::collections::VecDeque<CdpCommand> = cmds.into();
        while let Some(cmd) = queue.pop_front() {
            let res = self.transport.send(&cmd.method, cmd.params).await;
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
