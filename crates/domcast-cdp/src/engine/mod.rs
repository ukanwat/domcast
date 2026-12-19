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
pub use sink::{ArchiveSink, EventSink, PendingArchive, SelfCheck, Tap};
pub use session::{RecordingSession, SessionError};
pub use transport::{CdpTransport, Clock, MaybeSend, MaybeSync, TransportError, TransportEvent};
