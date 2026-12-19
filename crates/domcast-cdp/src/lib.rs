//! Engine-first Blink/CDP recorder for `domcast`.
//!
//! - [`engine`] (always built, wasm32-ready): the transport-agnostic recording core. It turns
//!   CDP events into a `.dcast` timeline through a [`CdpTransport`].
//! - `native` feature (default): Chrome launcher/attacher, WebSocket transport ([`WsTransport`]),
//!   [`CdpRecorder`], deterministic frame-stepping renderer, Markdown guide and live verifier.

pub mod assets;
pub mod engine;

#[cfg(feature = "native")]
pub mod chrome;
#[cfg(feature = "native")]
pub mod client;
#[cfg(feature = "native")]
pub mod guide;
#[cfg(feature = "native")]
pub mod recorder;
#[cfg(feature = "native")]
pub mod platform_fonts;
#[cfg(feature = "native")]
pub mod render;
#[cfg(feature = "native")]
pub mod server;
#[cfg(feature = "native")]
pub mod verify;

pub use assets::{
    absolutize_css_urls, collect_external_subresource_urls, decode_data_url, infer_mime,
    resolve_url, rewrite_archive_assets, rewrite_css,
};
pub use engine::{
    CdpCommand, CdpTransport, Clock, PendingArchive, ReadPacing, RecordOpts, RecorderEngine, RecordingSession,
    SessionError, TransportError, TransportEvent,
};

#[cfg(feature = "native")]
pub use chrome::{
    ChromeError, ChromeLaunchOpts, ChromeProcess, ResolvedCdp, TargetInfo, VersionInfo,
    fetch_json_list, fetch_json_version, find_chrome_binary, launch_chrome, pick_page_target,
    resolve_cdp_endpoint,
};
#[cfg(feature = "native")]
pub use client::{CdpClient, CdpError, CdpEvent};
#[cfg(feature = "native")]
pub use guide::{GuideError, GuideOpts, GuideReport, export_markdown_guide};
#[cfg(feature = "native")]
pub use recorder::{CdpRecorder, RecordReport, RecorderError, WsTransport};
#[cfg(feature = "native")]
pub use render::{RenderError, RenderOpts, RenderReport, VideoFormat, render_video};
#[cfg(feature = "native")]
pub use server::{EphemeralServer, RequestLog};
#[cfg(feature = "native")]
pub use verify::{BrowserVerifyReport, NodeLayout, VerifyBrowserError, layout_at, verify_in_browser};
