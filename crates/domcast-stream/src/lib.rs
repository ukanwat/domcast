//! Live streaming for `domcast`: the recording's events sent over a WebSocket as they are
//! produced (`domcast rec <url> --stream`). See the crate README and `STREAM.md`.
//!
//! ```text
//! engine ──▶ ArchiveSink ──tap──▶ StreamTap ──▶ Publisher (redact, mask, pack, sanitize)
//!                 ▲                    │
//!                 └── published events ┴──▶ Hub (seq, ring, state, queues) ──▶ StreamServer ──▶ viewers
//! ```
//!
//! The tee'd `.dcast` file is built from the same published events, so it equals the stream.

pub mod control;
pub mod frame;
pub mod hub;
pub mod pace;
pub mod split;
pub mod publish;
pub mod server;

pub use control::{Input, PageControl};
pub use hub::{ControlChange, Hub, HubConfig, HubStats, WirePrep};
pub use publish::{PublishOpts, Publisher};

/// `DOMCAST_STREAM_LOG=1`: one JSON line per input stage on stderr (received, dispatched,
/// ack queued, ack written) with the viewer's queue state, to diagnose a live session.
pub(crate) fn trace_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("DOMCAST_STREAM_LOG").is_some_and(|v| v != "0"))
}

pub(crate) fn trace(v: serde_json::Value) {
    if trace_on() {
        eprintln!("{v}");
    }
}
pub use server::{ServerOpts, StreamServer};

use domcast_cdp::engine::Tap;
use domcast_format::{DcastEvent, DcastMeta, FrameSnapshot};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StreamError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("invalid redaction rules: {0}")]
    Redact(#[from] domcast_format::DcastError),
}

/// Everything `rec --stream` configures.
#[derive(Debug, Clone)]
pub struct StreamOpts {
    pub server: ServerOpts,
    pub publish: PublishOpts,
    pub hub: HubConfig,
}

impl StreamOpts {
    pub fn new(addr: SocketAddr) -> Self {
        Self {
            server: ServerOpts::new(addr),
            publish: PublishOpts::default(),
            hub: HubConfig::default(),
        }
    }
}

/// The engine-side end of a stream: publishes each event and asset and hands the archive the
/// published events.
pub struct StreamTap {
    publisher: Publisher,
    hub: Arc<Mutex<Hub>>,
    /// Events of the state read being emitted, sent as one frame when it ends.
    read: Option<Vec<DcastEvent>>,
    /// Encodes stylesheet texts and assets before the hub's lock is taken.
    prep: WirePrep,
}

impl Tap for StreamTap {
    fn on_event(&mut self, event: DcastEvent) -> Vec<DcastEvent> {
        let out = self.publisher.event(event);
        match &mut self.read {
            Some(batch) => batch.extend(out.iter().cloned()),
            None if !out.is_empty() => {
                let (wire, ready) = self.prep.events(&out);
                let mut hub = self.hub.lock().unwrap();
                hub.insert(ready);
                hub.publish(&wire);
            }
            None => {}
        }
        out
    }

    fn on_read_result(&mut self, index: u64, done: bool) {
        if !done {
            self.read = Some(Vec::new());
        } else if let Some(batch) = self.read.take() {
            let (wire, ready) = self.prep.events(&batch);
            let mut hub = self.hub.lock().unwrap();
            hub.insert(ready);
            hub.publish_read(index, &wire);
        }
    }

    fn on_asset(&mut self, key: &str, mime: &str, bytes: &[u8]) -> Vec<DcastEvent> {
        let (asset, fixups) = self.publisher.asset(key, mime, bytes);
        let mut ready = asset.map(|a| self.prep.asset(a.hash, a.mime, a.bytes)).unwrap_or_default();
        let (wire, texts) = self.prep.events(&fixups);
        let mut hub = self.hub.lock().unwrap();
        hub.insert(std::mem::take(&mut ready));
        hub.insert(texts);
        if !fixups.is_empty() {
            hub.publish(&wire);
        }
        fixups
    }

    fn on_end(&mut self, meta: &mut DcastMeta, final_state: &mut Option<(u32, FrameSnapshot)>) {
        self.publisher.end(meta, final_state);
        self.hub.lock().unwrap().end(meta.duration_ms);
    }
}

/// A running stream server. Give [`tap`](Self::new)'s tap to the recorder
/// (`CdpRecorder::start_with_tap`), then [`set_control`](Self::set_control) for takeover.
pub struct LiveStream {
    pub hub: Arc<Mutex<Hub>>,
    server: StreamServer,
    control: server::SharedControl,
    pub token: Option<String>,
}

impl LiveStream {
    pub async fn new(opts: StreamOpts) -> Result<(Self, StreamTap), StreamError> {
        let publisher = Publisher::new(opts.publish)?;
        let hub = Arc::new(Mutex::new(Hub::new(opts.hub)));
        let control: server::SharedControl = Arc::new(OnceLock::new());
        let token = opts.server.token.clone();
        let server = StreamServer::bind(opts.server, hub.clone(), control.clone()).await?;
        let tap = StreamTap {
            publisher,
            hub: hub.clone(),
            read: None,
            prep: WirePrep::default(),
        };
        Ok((
            Self {
                hub,
                server,
                control,
                token,
            },
            tap,
        ))
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.server.local_addr
    }

    /// `ws://addr/` plus the viewer token, for printing.
    pub fn viewer_url(&self) -> String {
        let mut u = format!("ws://{}/", self.server.local_addr);
        if let Some(t) = &self.token {
            u.push_str("?t=");
            u.push_str(t);
        }
        u
    }

    /// Enables takeover through the recorder's session.
    pub fn set_control(&self, control: Arc<dyn PageControl>) {
        let _ = self.control.set(control);
    }

    pub fn stats(&self) -> HubStats {
        self.hub.lock().unwrap().stats()
    }

    /// Waits (bounded) until viewers drained their queues after `END`.
    pub async fn drain(&self, max: std::time::Duration) {
        let deadline = tokio::time::Instant::now() + max;
        while tokio::time::Instant::now() < deadline && self.hub.lock().unwrap().stats().clients > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
}
