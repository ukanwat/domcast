//! Native `.dcast` viewer: a small window on the OS webview (WKWebView on macOS,
//! WebView2 on Windows, WebKitGTK on Linux) via `wry` + `tao`, running the embedded
//! zero-dependency `@domcast/player`.
//!
//! Everything is served from an in-process custom protocol (`domcast://`); there is
//! no localhost server and no network access. The page runs under a strict CSP and
//! the recording itself still replays inside the player's `sandbox="allow-same-origin"`
//! iframe (never `allow-scripts`).
//!
//! ```no_run
//! use domcast_viewer::{ViewerOptions, open};
//! open(std::path::Path::new("demo.dcast"), ViewerOptions::default())?;
//! # Ok::<(), domcast_viewer::ViewerError>(())
//! ```

mod app;
#[cfg(target_os = "macos")]
mod menu;
mod protocol;
#[cfg(target_os = "macos")]
mod snapshot;

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// `b"DCAST\x01\x00\x00"`, see SCHEMA.md §1.
const MAGIC: [u8; 8] = *b"DCAST\x01\x00\x00";

#[derive(Debug, Error)]
pub enum ViewerError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path}: not a .dcast v1 file ({reason})")]
    InvalidFile { path: PathBuf, reason: String },
    #[error("window error: {0}")]
    Window(String),
    #[error("webview error: {0}")]
    WebView(#[from] wry::Error),
    #[error("player error: {0}")]
    Player(String),
    #[error("snapshot failed: {0}")]
    Snapshot(String),
}

impl ViewerError {
    /// Exit code following the CLI contract (SCHEMA.md §6): `3` for a missing or
    /// unreadable file, `2` for a file that isn't a `.dcast`, `1` otherwise.
    pub fn exit_code(&self) -> i32 {
        match self {
            ViewerError::Io { .. } => 3,
            ViewerError::InvalidFile { .. } => 2,
            _ => 1,
        }
    }
}

pub type Result<T> = std::result::Result<T, ViewerError>;

/// Options for [`open`] / [`run`]. `Default` gives a window sized to the recording,
/// paused at 0 ms, copy mode off.
#[derive(Debug, Clone, Default)]
pub struct ViewerOptions {
    /// Window title; defaults to the recording's `meta.title` (then the file name).
    pub title: Option<String>,
    /// Inner window size in logical pixels; defaults to the recording viewport plus
    /// the control bar, clamped to 480x320 ..= 1440x960.
    pub size: Option<(u32, u32)>,
    /// Seek here before showing the first frame.
    pub start_ms: u64,
    pub autoplay: bool,
    pub loop_playback: bool,
    /// Start in copy mode (paused, text selectable and copyable).
    pub copy_mode: bool,
    /// Hidden: render the first recording, write a PNG of the webview here, exit.
    /// macOS only (WKWebView `takeSnapshot`); used for WebKit fidelity checks.
    #[doc(hidden)]
    pub snapshot: Option<PathBuf>,
    /// Hidden, with `snapshot`: once the first recording is ready, open this one through
    /// the same event a drag-and-drop sends, then snapshot. Tests the drop path without
    /// synthetic mouse input.
    #[doc(hidden)]
    pub drop_after_load: Option<PathBuf>,
}

/// Open `path` in a native viewer window and block until every viewer window is
/// closed. Must be called from the main thread, at most once per process (the OS
/// event loop can't be recreated on macOS).
pub fn open(path: &Path, opts: ViewerOptions) -> Result<()> {
    run(vec![path.to_path_buf()], opts)
}

/// Like [`open`], for zero or more files: one window per file. With no files (as when
/// launched from Finder/Explorer by a file association) it waits briefly for the OS
/// "open file" event (macOS Apple Event) and otherwise shows an empty window that
/// accepts drag-and-drop and Cmd/Ctrl+O.
pub fn run(paths: Vec<PathBuf>, opts: ViewerOptions) -> Result<()> {
    for p in &paths {
        check_file(p)?;
    }
    app::run(paths, opts)
}

/// Cheap validation: the file exists and starts with the `.dcast` v1 header.
pub fn check_file(path: &Path) -> Result<()> {
    let mut header = [0u8; 16];
    let mut f = File::open(path).map_err(|source| ViewerError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    f.read_exact(&mut header)
        .map_err(|_| ViewerError::InvalidFile {
            path: path.to_path_buf(),
            reason: "shorter than the 16-byte header".into(),
        })?;
    if header[..8] != MAGIC {
        return Err(ViewerError::InvalidFile {
            path: path.to_path_buf(),
            reason: "bad magic/version header".into(),
        });
    }
    Ok(())
}

/// The recording's `meta.title`, if it has a non-empty one.
pub fn read_title(path: &Path) -> Result<Option<String>> {
    Ok(read_info(path)?.title)
}

/// What the window needs from `meta` before the page loads.
pub(crate) struct RecordingInfo {
    pub title: Option<String>,
    pub viewport: Option<(f64, f64)>,
}

pub(crate) fn read_info(path: &Path) -> Result<RecordingInfo> {
    #[derive(serde::Deserialize)]
    struct Doc {
        meta: Meta,
    }
    #[derive(serde::Deserialize)]
    struct Meta {
        #[serde(default)]
        title: String,
        viewport: Option<Vp>,
    }
    #[derive(serde::Deserialize)]
    struct Vp {
        w: f64,
        h: f64,
    }
    let doc: Doc = read_meta_json(path)?;
    let t = doc.meta.title.trim();
    Ok(RecordingInfo {
        title: (!t.is_empty()).then(|| t.to_string()),
        viewport: doc.meta.viewport.map(|v| (v.w, v.h)),
    })
}

fn read_meta_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let invalid = |reason: String| ViewerError::InvalidFile {
        path: path.to_path_buf(),
        reason,
    };
    let bytes = std::fs::read(path).map_err(|source| ViewerError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if bytes.len() < 16 || bytes[..8] != MAGIC {
        return Err(invalid("bad magic/version header".into()));
    }
    let meta_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    let gz = bytes
        .get(16..16usize.saturating_add(meta_len))
        .ok_or_else(|| invalid("truncated metadata section".into()))?;
    // The same inflate bound as the decoder (SCHEMA.md §1): past it the JSON ends short and fails.
    let limit = (512u64 << 20).min(64 * gz.len() as u64);
    let json = std::io::Read::take(flate2::read::GzDecoder::new(gz), limit);
    serde_json::from_reader(json).map_err(|e| invalid(format!("metadata: {e}")))
}

/// File name filter used for drops and the open dialog.
pub(crate) fn is_dcast_path(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dcast"))
}
