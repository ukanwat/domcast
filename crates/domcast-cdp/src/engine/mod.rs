//! Transport-agnostic recording core (no tokio, networking or filesystem; builds for
//! `wasm32-unknown-unknown`). See the crate README for the seam.

pub mod boot;
mod core;
mod mirror;
mod session;
pub mod sink;
pub mod transport;

pub use boot::{INTERACTION_BINDING, INTERACTION_JS, ISOLATED_WORLD};
pub use core::{CdpCommand, Followup, Purpose, RESYNC_EVENT, RecordOpts, RecorderEngine};
pub use sink::{ArchiveSink, EventSink, PendingArchive};
pub use session::{RecordingSession, SessionError};
pub use transport::{CdpTransport, Clock, MaybeSend, MaybeSync, TransportError, TransportEvent};
