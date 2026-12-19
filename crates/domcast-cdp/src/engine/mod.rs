//! Transport-agnostic recording core (no tokio, networking or filesystem; builds for
//! `wasm32-unknown-unknown`). See the crate README for the seam.

pub mod boot;
mod core;
mod mirror;
mod session;
pub mod transport;

pub use boot::{INTERACTION_BINDING, INTERACTION_JS, ISOLATED_WORLD};
pub use core::{RESYNC_EVENT, CdpCommand, Followup, PendingArchive, Purpose, RecordOpts, RecorderEngine};
pub use session::{RecordingSession, SessionError};
pub use transport::{CdpTransport, Clock, MaybeSend, MaybeSync, TransportError, TransportEvent};
