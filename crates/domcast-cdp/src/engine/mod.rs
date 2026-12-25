//! Transport-agnostic recording core (no tokio, networking or filesystem; builds for
//! `wasm32-unknown-unknown`). See the crate README for the seam.

pub mod boot;
mod core;
mod diff;
mod fonts;
mod ids;
mod mirror;
mod session;
pub mod sink;
pub mod transport;

pub use boot::{INTERACTION_BINDING, INTERACTION_JS, ISOLATED_WORLD};
pub use diff::diff_trees;
pub use fonts::{FontFiles, PlatformFace};
pub use core::{CdpCommand, Followup, Purpose, RESYNC_EVENT, ReadStats, ReadPacing, RecordOpts, RecorderEngine};
pub use sink::{ArchiveSink, EventSink, LostAsset, PendingArchive, SelfCheck, Tap};
pub use session::{RecordingSession, SessionError};
pub use transport::{CdpTransport, Clock, DialogState, MaybeSend, MaybeSync, TransportError, TransportEvent};

/// Diagnostics: is `DOMCAST_STREAM_LOG` (or `DOMCAST_ENGINE_TRACE`) set? Never on wasm.
pub(crate) fn trace_on() -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| ["DOMCAST_STREAM_LOG", "DOMCAST_ENGINE_TRACE"].iter().any(|k| std::env::var_os(k).is_some_and(|v| v != "0")))
    }
    #[cfg(target_arch = "wasm32")]
    false
}

/// The wall clock (ms) when tracing, else 0: for timing a step in a trace line.
pub(crate) fn trace_clock() -> f64 {
    #[cfg(not(target_arch = "wasm32"))]
    if trace_on() {
        return std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0);
    }
    0.0
}

/// One JSON line on stderr for a state-read milestone, stamped `t` with the wall clock (ms) as
/// the stream's trace is, so both line up.
pub(crate) fn trace(f: impl FnOnce() -> serde_json::Value) {
    #[cfg(not(target_arch = "wasm32"))]
    if trace_on() {
        let mut v = f();
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0);
        v["t"] = serde_json::json!(t);
        eprintln!("{v}");
    }
    #[cfg(target_arch = "wasm32")]
    let _ = f;
}
