//! Engine-first Blink/CDP multi-page recorder, deterministic headless Chrome frame-stepper,
//! Markdown SOP guide screenshotter, and live browser replay verifier for `domcast`.

pub mod assets;
pub mod chrome;
pub mod client;
pub mod guide;
pub mod recorder;
pub mod render;
pub mod server;
pub mod verify;

pub use assets::{
    collect_external_subresource_urls, decode_data_url, infer_mime, resolve_url,
    rewrite_archive_assets, rewrite_css,
};
pub use chrome::{
    ChromeError, ChromeLaunchOpts, ChromeProcess, ResolvedCdp, TargetInfo, VersionInfo,
    fetch_json_list, fetch_json_version, find_chrome_binary, launch_chrome, pick_best_page_target,
    resolve_cdp_endpoint,
};
pub use client::{CdpClient, CdpError, CdpEvent};
pub use guide::{GuideError, GuideOpts, GuideReport, export_markdown_guide};
pub use recorder::{CAPTURE_HOOK_JS, CdpRecorder, RecordOpts, RecorderError};
pub use render::{RenderError, RenderOpts, RenderReport, VideoFormat, render_video};
pub use server::EphemeralServer;
pub use verify::{BrowserVerifyReport, VerifyBrowserError, verify_in_browser};
