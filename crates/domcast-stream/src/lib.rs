//! Live streaming for `domcast`: the recording's events sent over a WebSocket as they are
//! produced (`domcast rec <url> --stream`). See the crate README and `STREAM.md`.
//!
//! ```text
//! engine ──▶ ArchiveSink ──▶ .dcast (packed, then `patch`ed with the --redact rules at stop)
//!                 │
//!                 └─tap──▶ StreamTap ──▶ Publisher (redact, pack, sanitize) ──▶ Hub ──▶ StreamServer ──▶ viewers
//! ```
//!
//! The stream observes the recording and never changes it: the file is the same with or
//! without `--stream`. Both redact the same engine events with the same rules and the same
//! code (`domcast_opt::patch` / `LivePatch`, built on `rewrite.rs`). The one difference is time:
//! a file is redacted once the whole recording is known (a node that only matches later is
//! redacted from the start), a stream when each event is sent (a value still being typed is
//! masked while it may become a match). Sensitive inputs are masked by the engine itself.

pub mod control;
pub mod frame;
pub mod hub;
pub mod journal;
pub mod pace;
pub mod publish;
pub mod server;
mod subset;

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
pub use server::{ServerOpts, StreamServer, random_token};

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
    /// `token` is the viewer token every connection needs ([`random_token`] makes one).
    pub fn new(addr: SocketAddr, token: String) -> Self {
        Self {
            server: ServerOpts::new(addr, token),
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
    fn on_event(&mut self, event: &DcastEvent) {
        // Media (tile frames, sound) is its own track: sent as captured, never batched with the
        // state read in progress.
        let media = matches!(event.payload, domcast_format::EventPayload::Tile(_) | domcast_format::EventPayload::Aud(_));
        let out = self.publisher.event(event.clone());
        match &mut self.read {
            Some(batch) if !media => batch.extend(out),
            _ if !out.is_empty() => {
                let (wire, ready) = self.prep.events(&out);
                let mut hub = self.hub.lock().unwrap();
                hub.insert(ready);
                hub.publish(&wire);
            }
            _ => {}
        }
    }

    fn on_read_result(&mut self, index: u64, done: bool) {
        if !done {
            self.read = Some(Vec::new());
        } else if let Some(batch) = self.read.take() {
            let at = std::time::Instant::now();
            let (wire, ready) = self.prep.events(&batch);
            let prep = at.elapsed().as_millis();
            let mut hub = self.hub.lock().unwrap();
            let locked = at.elapsed().as_millis();
            hub.insert(ready);
            hub.publish_read(index, &wire);
            let ms = at.elapsed().as_millis();
            if ms >= 5 {
                trace(serde_json::json!({ "ev": "tap", "t": hub::wall_ms(), "read": index, "prep": prep, "lock": locked - prep, "ms": ms, "events": batch.len() }));
            }
        }
    }

    fn on_asset(&mut self, key: &str, mime: &str, bytes: &[u8]) {
        let at = std::time::Instant::now();
        self.asset(key, mime, bytes);
        let ms = at.elapsed().as_millis();
        if ms >= 5 {
            trace(serde_json::json!({ "ev": "tapasset", "t": hub::wall_ms(), "mime": mime, "bytes": bytes.len(), "ms": ms }));
        }
    }

    fn on_end(&mut self, meta: &DcastMeta, _final_state: Option<&(u32, FrameSnapshot)>) {
        self.hub.lock().unwrap().end(meta.duration_ms);
    }

    fn on_dialog(&mut self, dialog: Option<&serde_json::Value>) {
        let shown = dialog.map(|d| self.publisher.dialog(d));
        self.hub.lock().unwrap().set_dialog(shown);
    }
}

impl StreamTap {
    fn asset(&mut self, key: &str, mime: &str, bytes: &[u8]) {
        let (asset, fixups) = self.publisher.asset(key, mime, bytes);
        let mut ready = asset.map(|a| self.prep.asset(a.hash, a.mime, a.bytes)).unwrap_or_default();
        let (wire, texts) = self.prep.events(&fixups);
        let mut hub = self.hub.lock().unwrap();
        hub.insert(std::mem::take(&mut ready));
        hub.insert(texts);
        if !fixups.is_empty() {
            hub.publish(&wire);
        }
    }
}

/// A running stream server. Give [`tap`](Self::new)'s tap to the recorder
/// (`CdpRecorder::start_with_tap`), then [`set_control`](Self::set_control) for takeover.
pub struct LiveStream {
    pub hub: Arc<Mutex<Hub>>,
    server: StreamServer,
    control: server::SharedControl,
    pub token: String,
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

    /// `ws://addr/?t=<viewer token>`, for printing.
    pub fn viewer_url(&self) -> String {
        format!("ws://{}/?t={}", self.server.local_addr, self.token)
    }

    /// Enables takeover through the recorder's session.
    pub fn set_control(&self, control: Arc<dyn PageControl>) {
        let _ = self.control.set(control);
    }

    /// The bits/s the recorder's pixel tile encoders may produce, kept up to date from the
    /// viewers' links ([`Hub::update_media_budget`]); give it to `RecordOpts::tile_budget`.
    pub fn media_budget(&self) -> Arc<std::sync::atomic::AtomicU64> {
        self.hub.lock().unwrap().media_budget()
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
