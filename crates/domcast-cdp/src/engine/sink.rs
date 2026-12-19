//! Where the engine's output goes. The engine streams finished `.dcast` events and captured
//! asset bytes into an [`EventSink`] as they happen; [`ArchiveSink`] (the `.dcast` file writer)
//! collects them and packs the archive at the end. A live sink (e.g. a WebSocket for
//! `rec --live`) implements the same trait.

use super::transport::MaybeSend;
use crate::assets::{collect_external_subresource_urls, infer_mime, rewrite_archive_assets};
use domcast_format::{DcastArchive, DcastDocument, DcastEvent, DcastMeta, FLAG_HAS_TRACE, FLAG_SANITIZED};
use std::collections::{BTreeMap, HashMap};

/// Receives a recording incrementally.
///
/// Contract:
/// - `on_event`: timeline order, `t` in ms since the first keyframe and non-decreasing. The
///   first event is a `kf` at `t = 0`. URLs are the page's original URLs (packing them into
///   `dcast://a/<hash>` is the sink's job, using the bytes from `on_asset`).
/// - `on_asset`: exact bytes for a URL the page loaded (or a `canvas:<hash>` key referenced by a
///   `can` event). The same key may arrive again with newer bytes; last wins.
/// - `on_end`: called once with the final metadata (pages, markers, duration); nothing follows.
pub trait EventSink: MaybeSend {
    fn on_event(&mut self, event: DcastEvent);
    fn on_asset(&mut self, key: &str, mime: &str, bytes: Vec<u8>);
    fn on_end(&mut self, meta: DcastMeta);
}

#[derive(Debug, Clone)]
struct Asset {
    mime: String,
    bytes: Vec<u8>,
}

/// The `.dcast` file writer: buffers the stream, then [`take`](Self::take) yields a
/// [`PendingArchive`] to pack, sanitize and encode.
#[derive(Default)]
pub struct ArchiveSink {
    events: Vec<DcastEvent>,
    assets: HashMap<String, Asset>,
    meta: Option<DcastMeta>,
}

impl ArchiveSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_asset(&self, key: &str) -> bool {
        self.assets.contains_key(key)
    }

    /// The finished recording (empty if `on_end` has not been called).
    pub fn take(&mut self) -> Option<PendingArchive> {
        let meta = self.meta.take()?;
        Some(PendingArchive {
            archive: DcastArchive::new(DcastDocument {
                v: 1,
                meta,
                assets: BTreeMap::new(),
                audio: Vec::new(),
                events: std::mem::take(&mut self.events),
            }),
            assets: std::mem::take(&mut self.assets),
            cookies: None,
            user_agent: None,
        })
    }
}

impl EventSink for ArchiveSink {
    fn on_event(&mut self, event: DcastEvent) {
        self.events.push(event);
    }

    fn on_asset(&mut self, key: &str, mime: &str, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.assets.insert(
                key.to_string(),
                Asset {
                    mime: mime.to_string(),
                    bytes,
                },
            );
        }
    }

    fn on_end(&mut self, meta: DcastMeta) {
        self.meta = Some(meta);
    }
}

/// A recorded document whose external URLs are not yet packed. The host may fetch
/// [`missing_urls`](Self::missing_urls) (natively over HTTP, in an extension via `fetch`) and
/// [`add_asset`](Self::add_asset) them before [`finalize`](Self::finalize).
pub struct PendingArchive {
    archive: DcastArchive,
    assets: HashMap<String, Asset>,
    /// `Cookie` header of the recorded page, for an authenticated fetch fallback.
    pub cookies: Option<String>,
    pub user_agent: Option<String>,
}

impl PendingArchive {
    pub fn document(&self) -> &DcastDocument {
        &self.archive.doc
    }

    /// External `http(s)` subresources referenced by the document but never captured.
    pub fn missing_urls(&self) -> Vec<String> {
        let mut urls: Vec<String> = collect_external_subresource_urls(&self.archive)
            .into_iter()
            .filter(|u| !self.assets.contains_key(u))
            .collect();
        urls.sort();
        urls
    }

    pub fn add_asset(&mut self, url: String, mime: Option<&str>, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        let mime = infer_mime(&url, mime, &bytes);
        self.assets.insert(url, Asset { mime, bytes });
    }

    /// Packs assets, rewrites every external URL to `dcast://a/<hash>` (inlining `@import`ed
    /// stylesheets), sanitizes and sets the header flags.
    pub fn finalize(self) -> Result<DcastArchive, domcast_format::DcastError> {
        let mut archive = self.archive;
        archive.doc.events.sort_by_key(|e| e.t);
        let css_by_url: HashMap<String, String> = self
            .assets
            .iter()
            .filter(|(_, a)| a.mime.starts_with("text/css"))
            .filter_map(|(u, a)| Some((u.clone(), String::from_utf8(a.bytes.clone()).ok()?)))
            .collect();
        let mut assets: Vec<(String, Asset)> = self.assets.into_iter().collect();
        assets.sort_by(|a, b| a.0.cmp(&b.0));
        let mut url_to_hash = HashMap::new();
        for (url, asset) in assets {
            let orig = (url.starts_with("http://") || url.starts_with("https://")).then(|| url.clone());
            let hash = archive.add_asset(asset.bytes, asset.mime, orig);
            url_to_hash.insert(url, hash);
        }
        rewrite_archive_assets(&mut archive, &url_to_hash, &css_by_url);
        archive.sanitize();
        if archive.doc.has_trace() {
            archive.flags |= FLAG_HAS_TRACE;
        }
        archive.flags |= FLAG_SANITIZED;
        archive.rebuild_asset_offsets()?;
        Ok(archive)
    }
}
