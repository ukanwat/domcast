use crate::schema::{
    ASSET_URL_PREFIX, AssetEntry, ENC_GZIP, compressible_mime, DcastDocument, FLAG_HAS_AUDIO, FLAG_HAS_TRACE, FLAG_SANITIZED,
    FORMAT_VERSION, MAGIC,
};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use crate::sheet_text::{CSS_MIME, externalize, for_each_sheet_text, sheet_text_ref};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use thiserror::Error;

pub const HEADER_LEN: usize = 16;
/// Default inflate cap for the JSON section (SCHEMA.md §1): 512 MiB.
pub const MAX_JSON_BYTES: u64 = 512 * 1024 * 1024;
/// The JSON section may inflate to at most this multiple of its compressed size (real recordings: < 10×).
pub const MAX_INFLATE_RATIO: u64 = 64;

#[derive(Debug, Error)]
pub enum DcastError {
    #[error("file too short: expected at least {HEADER_LEN} bytes, got {0}")]
    TruncatedHeader(usize),
    #[error("invalid magic/version header: expected DCAST\\x01\\x00\\x00")]
    InvalidMagic,
    #[error("unsupported format version: {0} (expected {FORMAT_VERSION})")]
    UnsupportedVersion(u32),
    #[error("truncated metadata section: header claims {meta_len} bytes, only {available} available")]
    TruncatedMeta { meta_len: usize, available: usize },
    #[error("asset '{key}' has an unknown content encoding '{enc}'")]
    UnknownEncoding { key: String, enc: String },
    #[error("asset '{key}' referenced in document is missing from archive bytes")]
    MissingAsset { key: String },
    #[error("asset '{key}' offset/length out of bounds (off={off}, len={len}, pack_len={pack_len})")]
    AssetOutOfBounds {
        key: String,
        off: u64,
        len: u64,
        pack_len: usize,
    },
    #[error("JSON section inflates to {declared} bytes, over the {limit}-byte limit")]
    InflateLimit { declared: u64, limit: u64 },
    #[error("gzip error: {0}")]
    Gzip(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid selector: {0}")]
    InvalidSelector(String),
    #[error("timestamp {t_ms}ms has no preceding keyframe")]
    NoKeyframe { t_ms: u64 },
}

pub type Result<T> = std::result::Result<T, DcastError>;

/// In-memory representation of a decoded `.dcast` v1 archive.
///
/// Stylesheet text is inline here; in the encoded bytes it is `text/css` assets referenced by
/// hash ([`crate::sheet_text`]): `encode` makes the references, `decode` resolves them.
#[derive(Debug, Clone)]
pub struct DcastArchive {
    pub doc: DcastDocument,
    pub assets: HashMap<String, Vec<u8>>,
    /// Raw header flags bitfield (`FLAG_HAS_AUDIO`, `FLAG_HAS_TRACE`, `FLAG_SANITIZED`).
    pub flags: u32,
}

impl DcastArchive {
    pub fn new(doc: DcastDocument) -> Self {
        let mut flags = 0u32;
        if doc.has_audio() {
            flags |= FLAG_HAS_AUDIO;
        }
        if doc.has_trace() {
            flags |= FLAG_HAS_TRACE;
        }
        Self {
            doc,
            assets: HashMap::new(),
            flags,
        }
    }

    pub fn is_sanitized(&self) -> bool {
        (self.flags & FLAG_SANITIZED) != 0
    }

    pub fn has_audio(&self) -> bool {
        (self.flags & FLAG_HAS_AUDIO) != 0 || self.doc.has_audio()
    }

    pub fn has_trace(&self) -> bool {
        (self.flags & FLAG_HAS_TRACE) != 0 || self.doc.has_trace()
    }

    /// Computes the canonical 16-hex-char lowercase SHA-256 asset ID.
    pub fn asset_hash(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        hex::encode(&digest[..8])
    }

    /// Builds a `dcast://a/<hash>` asset URL.
    pub fn asset_url(hash: &str) -> String {
        format!("{ASSET_URL_PREFIX}{hash}")
    }

    /// Adds a binary asset (deduplicated by 16-hex SHA-256 prefix) and returns its hash key.
    pub fn add_asset(
        &mut self,
        bytes: Vec<u8>,
        mime: impl Into<String>,
        orig_url: Option<String>,
    ) -> String {
        let hash = Self::asset_hash(&bytes);
        let len = bytes.len() as u64;
        let mime = mime.into();
        self.assets.entry(hash.clone()).or_insert(bytes);
        match self.doc.assets.get_mut(&hash) {
            Some(entry) => {
                entry.len = len;
                if entry.orig_url.is_none() && orig_url.is_some() {
                    entry.orig_url = orig_url;
                }
            }
            None => {
                self.doc.assets.insert(
                    hash.clone(),
                    AssetEntry {
                        off: 0,
                        len,
                        mime,
                        orig_url,
                        enc: None,
                    },
                );
            }
        }
        hash
    }

    /// Recomputes deterministic `off`/`len` values across `self.doc.assets` and returns the packed binary bytes.
    pub fn build_asset_pack(&mut self) -> Result<Vec<u8>> {
        let (pack, _) = self.pack_assets_internal()?;
        self.doc.assets = self.recomputed_asset_table()?;
        Ok(pack)
    }

    /// Updates `self.doc.assets[k].off` and `.len` to match the deterministic binary packing order.
    pub fn rebuild_asset_offsets(&mut self) -> Result<()> {
        self.doc.assets = self.recomputed_asset_table()?;
        Ok(())
    }

    fn recomputed_asset_table(&self) -> Result<std::collections::BTreeMap<String, AssetEntry>> {
        let mut table = self.doc.assets.clone();
        let mut offset: u64 = 0;
        for (key, entry) in table.iter_mut() {
            let data = self
                .assets
                .get(key)
                .ok_or_else(|| DcastError::MissingAsset { key: key.clone() })?;
            entry.off = offset;
            entry.len = data.len() as u64;
            entry.enc = None;
            offset = offset.saturating_add(entry.len);
        }
        Ok(table)
    }

    fn pack_assets_internal(&self) -> Result<(Vec<u8>, std::collections::BTreeMap<String, AssetEntry>)> {
        Self::pack(self.doc.assets.clone(), &self.assets, &BTreeMap::new())
    }

    /// Packs the assets of `table` from `assets` (or `extra`) in table order.
    fn pack(
        mut table: BTreeMap<String, AssetEntry>,
        assets: &HashMap<String, Vec<u8>>,
        extra: &BTreeMap<String, Vec<u8>>,
    ) -> Result<(Vec<u8>, BTreeMap<String, AssetEntry>)> {
        let get = |key: &String| {
            assets
                .get(key)
                .or_else(|| extra.get(key))
                .ok_or_else(|| DcastError::MissingAsset { key: key.clone() })
        };
        let mut total_len = 0usize;
        for key in table.keys() {
            total_len = total_len.saturating_add(get(key)?.len());
        }
        let mut pack = Vec::with_capacity(total_len);
        let mut offset: u64 = 0;
        for (key, entry) in table.iter_mut() {
            let raw = get(key)?;
            let gz;
            let data: &[u8] = if compressible_mime(&entry.mime) {
                gz = gzip(raw)?;
                entry.enc = Some(ENC_GZIP.into());
                &gz
            } else {
                entry.enc = None;
                raw
            };
            entry.off = offset;
            entry.len = data.len() as u64;
            pack.extend_from_slice(data);
            offset = offset.saturating_add(entry.len);
        }
        Ok((pack, table))
    }

    /// Encodes the archive into the exact `.dcast` v1 2-section binary container.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut doc_clone = self.doc.clone();
        let mut css = BTreeMap::new();
        for_each_sheet_text(&mut doc_clone, |v| {
            externalize(v, &mut |text| {
                let hash = Self::asset_hash(text.as_bytes());
                css.entry(hash.clone()).or_insert_with(|| text.as_bytes().to_vec());
                hash
            })
        });
        // A stylesheet text asset is made from the text, whatever loaded the same bytes: the
        // same entry every time, so encoding what was decoded writes the same file.
        for (hash, bytes) in &css {
            doc_clone.assets.insert(hash.clone(), AssetEntry {
                off: 0,
                len: bytes.len() as u64,
                mime: CSS_MIME.into(),
                orig_url: None,
                enc: None,
            });
        }
        let mut table = std::mem::take(&mut doc_clone.assets);
        let kept = referenced_closure(&doc_clone, &table, &self.assets, &css)?;
        table.retain(|k, _| kept.contains(k.as_str()) || !is_hash_key(k));
        let (pack, table) = Self::pack(table, &self.assets, &css)?;
        doc_clone.v = FORMAT_VERSION;
        // `meta.markers` is an index of the `mark` events, rebuilt on every write.
        doc_clone.meta.markers = doc_clone.markers();
        doc_clone.assets = table;

        let json_bytes = serde_json::to_vec(&doc_clone)?;
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&json_bytes)?;
        let meta_gz = gz.finish()?;

        let mut flags = self.flags & FLAG_SANITIZED;
        if doc_clone.has_audio() {
            flags |= FLAG_HAS_AUDIO;
        }
        if doc_clone.has_trace() {
            flags |= FLAG_HAS_TRACE;
        }

        let meta_len = u32::try_from(meta_gz.len()).map_err(|_| {
            DcastError::Gzip(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "metadata section exceeds u32::MAX bytes",
            ))
        })?;

        let mut out = Vec::with_capacity(HEADER_LEN + meta_gz.len() + pack.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&meta_len.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&meta_gz);
        out.extend_from_slice(&pack);
        Ok(out)
    }

    /// Decodes a `.dcast` v1 binary buffer into a `DcastArchive`.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        Self::decode_with_limit(bytes, MAX_JSON_BYTES)
    }

    /// [`decode`](Self::decode) with an explicit inflate cap for the JSON section. The gzip trailer
    /// declares the uncompressed size; it must fit `min(max_json_bytes, 64 × compressed)`, and
    /// inflation stops as soon as it produces more than it declared.
    pub fn decode_with_limit(bytes: &[u8], max_json_bytes: u64) -> Result<Self> {
        if bytes.len() < HEADER_LEN {
            return Err(DcastError::TruncatedHeader(bytes.len()));
        }
        if &bytes[0..8] != MAGIC {
            return Err(DcastError::InvalidMagic);
        }
        let meta_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let flags = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        let available = bytes.len() - HEADER_LEN;
        if meta_len > available {
            return Err(DcastError::TruncatedMeta {
                meta_len,
                available,
            });
        }
        let gz_slice = &bytes[HEADER_LEN..HEADER_LEN + meta_len];
        let asset_pack = &bytes[HEADER_LEN + meta_len..];

        let limit = max_json_bytes.min(MAX_INFLATE_RATIO * meta_len as u64);
        let declared = match gz_slice.len() {
            n if n >= 18 => u64::from(u32::from_le_bytes(gz_slice[n - 4..].try_into().unwrap())),
            _ => u64::MAX,
        };
        if declared > limit {
            return Err(DcastError::InflateLimit { declared, limit });
        }
        let mut json_bytes = Vec::with_capacity(declared as usize);
        GzDecoder::new(gz_slice).take(declared + 1).read_to_end(&mut json_bytes)?;
        if json_bytes.len() as u64 != declared {
            return Err(DcastError::InflateLimit { declared: json_bytes.len() as u64, limit: declared });
        }
        // Deep DOMs nest two JSON levels per DOM level: no recursion limit.
        let mut doc: DcastDocument = {
            use serde::Deserialize;
            let mut de = serde_json::Deserializer::from_slice(&json_bytes);
            de.disable_recursion_limit();
            DcastDocument::deserialize(&mut de)?
        };
        if doc.v != FORMAT_VERSION {
            return Err(DcastError::UnsupportedVersion(doc.v));
        }
        doc.upgrade_index_only_markers();

        let mut assets = HashMap::with_capacity(doc.assets.len());
        for (key, entry) in &doc.assets {
            let end = entry
                .off
                .checked_add(entry.len)
                .ok_or_else(|| DcastError::AssetOutOfBounds {
                    key: key.clone(),
                    off: entry.off,
                    len: entry.len,
                    pack_len: asset_pack.len(),
                })?;
            let start_usize = usize::try_from(entry.off).map_err(|_| DcastError::AssetOutOfBounds {
                key: key.clone(),
                off: entry.off,
                len: entry.len,
                pack_len: asset_pack.len(),
            })?;
            let end_usize = usize::try_from(end).map_err(|_| DcastError::AssetOutOfBounds {
                key: key.clone(),
                off: entry.off,
                len: entry.len,
                pack_len: asset_pack.len(),
            })?;
            if end_usize > asset_pack.len() {
                return Err(DcastError::AssetOutOfBounds {
                    key: key.clone(),
                    off: entry.off,
                    len: entry.len,
                    pack_len: asset_pack.len(),
                });
            }
            let stored = &asset_pack[start_usize..end_usize];
            let raw = match entry.enc.as_deref() {
                None => stored.to_vec(),
                Some(ENC_GZIP) => {
                    let mut out = Vec::new();
                    GzDecoder::new(stored).read_to_end(&mut out)?;
                    out
                }
                Some(other) => return Err(DcastError::UnknownEncoding { key: key.clone(), enc: other.into() }),
            };
            assets.insert(key.clone(), raw);
        }
        inline_sheet_texts(&mut doc, &mut assets, &json_bytes);

        Ok(Self { doc, assets, flags })
    }

    pub fn read_file(path: impl AsRef<Path>) -> Result<Self> {
        let bytes = fs::read(path)?;
        Self::decode(&bytes)
    }

    pub fn write_file(&self, path: impl AsRef<Path>) -> Result<()> {
        let encoded = self.encode()?;
        if let Some(parent) = path.as_ref().parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, encoded)?;
        Ok(())
    }

    /// Runs the zero-trust sanitizer over the archive and sets `FLAG_SANITIZED`.
    pub fn sanitize(&mut self) -> crate::sanitize::SanitizeStats {
        let stats = crate::sanitize::sanitize_document(&mut self.doc);
        self.flags |= FLAG_SANITIZED;
        stats
    }

    /// Total raw byte size of all binary assets in memory.
    pub fn total_asset_bytes(&self) -> usize {
        self.assets.values().map(|v| v.len()).sum()
    }
}

/// A file holds exactly the closure of what its timeline references (SCHEMA.md §2): the
/// asset keys named anywhere in the document (events, audio, annotations, metadata), plus the
/// keys named inside referenced text assets (a stylesheet's `url()`s), transitively. A key is
/// named by a run of exactly 16 or 64 lowercase hex digits; an extra match only keeps an asset.
fn referenced_closure(
    doc: &DcastDocument,
    table: &BTreeMap<String, AssetEntry>,
    assets: &HashMap<String, Vec<u8>>,
    extra: &BTreeMap<String, Vec<u8>>,
) -> Result<std::collections::HashSet<String>> {
    let mut kept = std::collections::HashSet::new();
    let mut todo: Vec<String> = Vec::new();
    let scan = |bytes: &[u8], kept: &mut std::collections::HashSet<String>, todo: &mut Vec<String>| {
        let mut i = 0;
        while i < bytes.len() {
            let run = bytes[i..].iter().take_while(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b)).count();
            if run == 16 || run == 64 {
                let key = String::from_utf8_lossy(&bytes[i..i + run]).into_owned();
                if table.contains_key(&key) && kept.insert(key.clone()) {
                    todo.push(key);
                }
            }
            i += run.max(1);
        }
    };
    scan(&serde_json::to_vec(doc)?, &mut kept, &mut todo);
    while let Some(key) = todo.pop() {
        let text = table.get(&key).is_some_and(|e| compressible_mime(&e.mime));
        if let Some(bytes) = assets.get(&key).or_else(|| extra.get(&key)).filter(|_| text) {
            scan(bytes, &mut kept, &mut todo);
        }
    }
    Ok(kept)
}

/// Asset keys are content hashes (16 or 64 lowercase hex digits); any other key is kept as is.
fn is_hash_key(k: &str) -> bool {
    (k.len() == 16 || k.len() == 64) && k.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Resolves stylesheet text references to their text. The assets used only that way leave the
/// archive (`encode` makes them again from the text, which edits may have changed); a missing
/// or non-UTF-8 asset leaves its reference in place (`verify` reports it).
fn inline_sheet_texts(doc: &mut DcastDocument, assets: &mut HashMap<String, Vec<u8>>, json: &[u8]) {
    let mut uses: HashMap<String, usize> = HashMap::new();
    for_each_sheet_text(doc, |v| {
        let Some(hash) = sheet_text_ref(v).map(str::to_owned) else { return };
        if let Some(text) = assets.get(&hash).and_then(|b| std::str::from_utf8(b).ok()) {
            *v = text.to_owned();
            *uses.entry(hash).or_default() += 1;
        }
    });
    if uses.is_empty() {
        return;
    }
    // Every `dcast://a/<hash>` in the document as read: an asset referenced only as stylesheet
    // text has as many of them as it had uses above.
    let prefix = ASSET_URL_PREFIX.as_bytes();
    let mut refs: HashMap<&[u8], usize> = HashMap::new();
    let mut i = 0;
    while let Some(at) = json[i..].windows(prefix.len()).position(|w| w == prefix) {
        let start = i + at + prefix.len();
        let end = start + json[start..].iter().take_while(|b| b.is_ascii_hexdigit()).count();
        *refs.entry(&json[start..end]).or_default() += 1;
        i = end;
    }
    for (hash, n) in uses {
        if refs.get(hash.as_bytes()).copied().unwrap_or(0) == n {
            assets.remove(&hash);
            doc.assets.remove(&hash);
        }
    }
}

/// Deterministic gzip (no timestamp or name in the header): the same bytes encode the same.
fn gzip(raw: &[u8]) -> Result<Vec<u8>> {
    let mut gz = GzEncoder::new(Vec::with_capacity(raw.len() / 4 + 64), Compression::default());
    gz.write_all(raw)?;
    Ok(gz.finish()?)
}
