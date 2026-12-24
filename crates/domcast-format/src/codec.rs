use crate::schema::{
    ASSET_URL_PREFIX, AssetEntry, ENC_GZIP, Extra, compressible_mime, DcastDocument, FLAG_HAS_AUDIO, FLAG_HAS_TRACE, FLAG_SANITIZED, FLAG_STRUCTURED,
    FLAGS_MUST_UNDERSTAND, FLAGS_UNDERSTOOD, FORMAT_VERSION, MAGIC,
};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use crate::timeline::MAX_TIMELINE_RATIO;
use crate::sheet_text::{CSS_MIME, externalize, for_each_sheet_text, sheet_text_ref};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use thiserror::Error;

pub const HEADER_LEN: usize = 16;
/// Default inflate cap for a whole file (SCHEMA.md §1): the JSON section and every gzip asset
/// together inflate to at most 512 MiB.
pub const MAX_JSON_BYTES: u64 = 512 * 1024 * 1024;
/// The JSON section nests at most this many arrays/objects (SCHEMA.md §1): the document's own
/// structure plus two levels per DOM level, for a DOM [`crate::MAX_DOM_DEPTH`] levels deep. Deeper text is
/// rejected before parsing, so the recursive parse and the tree walks after it fit their stack.
pub const MAX_JSON_DEPTH: usize = 64 + 2 * crate::depth::MAX_DOM_DEPTH;
/// A gzip member (the JSON section or one asset) may inflate to at most this multiple of its
/// compressed size (real recordings: < 10×).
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
    #[error("asset '{key}' inflates to {declared} bytes, over its {limit}-byte limit (64 × stored, within the file's inflate cap)")]
    AssetInflateLimit { key: String, declared: u64, limit: u64 },
    #[error("JSON section nests deeper than {limit} levels (a DOM deeper than 1,024)")]
    JsonTooDeep { limit: usize },
    #[error("asset '{key}' (off={off}, len={len}) overlaps asset '{other}' in the asset pack")]
    AssetRangeOverlap { key: String, other: String, off: u64, len: u64 },
    #[error("gzip error: {0}")]
    Gzip(#[from] std::io::Error),
    #[error("structured timeline: {0}")]
    Timeline(&'static str),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid selector: {0}")]
    InvalidSelector(String),
    #[error("cannot insert: {0}")]
    InvalidInsert(String),
    #[error("timestamp {t_ms}ms has no preceding keyframe")]
    NoKeyframe { t_ms: u64 },
    #[error("the file needs features this reader does not implement (must-understand header flags 0x{bits:08x}); use a newer domcast")]
    UnsupportedFeature { bits: u32 },
}

impl DcastError {
    /// Stable error code for the CLI's `--json` output and the wasm core (the player throws the
    /// same): a malformed asset table and a too-deep JSON have their own, any other unreadable file is `INVALID_DCAST`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::AssetOutOfBounds { .. } => "ASSET_OUT_OF_BOUNDS",
            Self::AssetRangeOverlap { .. } => "ASSET_RANGE_OVERLAP",
            Self::JsonTooDeep { .. } => "JSON_TOO_DEEP",
            Self::UnsupportedFeature { .. } => "UNSUPPORTED_FEATURE",
            _ => "INVALID_DCAST",
        }
    }
}

pub type Result<T> = std::result::Result<T, DcastError>;

/// How the document's JSON is stored (SCHEMA.md §1). Both hold the same bytes of JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineEncoding {
    /// As columns ([`crate::timeline`]), gzipped; readers before 1.1 refuse the file.
    Structured,
    /// As it is, gzipped: every v1 reader reads it.
    Json,
}

static JSON_BY_DEFAULT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What [`DcastArchive::encode`] writes from now on in this process (at first: structured).
pub fn set_default_encoding(encoding: TimelineEncoding) {
    JSON_BY_DEFAULT.store(encoding == TimelineEncoding::Json, std::sync::atomic::Ordering::Relaxed);
}

/// The encoding [`DcastArchive::encode`] writes in this process.
pub fn default_encoding() -> TimelineEncoding {
    match JSON_BY_DEFAULT.load(std::sync::atomic::Ordering::Relaxed) {
        true => TimelineEncoding::Json,
        false => TimelineEncoding::Structured,
    }
}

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
    /// Unknown fields of the stylesheet-text asset entries `decode` resolved: `encode` re-makes
    /// those entries, with these fields when it makes the same asset (SCHEMA.md §4.3).
    pub sheet_asset_extra: BTreeMap<String, Extra>,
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
            sheet_asset_extra: BTreeMap::new(),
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

    /// The key for `bytes` in a store where `taken_by_other(key)` says whether `key` already
    /// names different bytes: the 16-hex prefix, or on such a clash the full 64-hex SHA-256, so
    /// one asset never stands in for another (SCHEMA.md §2).
    pub fn asset_key(bytes: &[u8], taken_by_other: impl Fn(&str) -> bool) -> String {
        let digest = Sha256::digest(bytes);
        let short = hex::encode(&digest[..8]);
        if taken_by_other(&short) { hex::encode(digest) } else { short }
    }

    /// Builds a `dcast://a/<hash>` asset URL.
    pub fn asset_url(hash: &str) -> String {
        format!("{ASSET_URL_PREFIX}{hash}")
    }

    /// Adds a binary asset (deduplicated by content, see [`Self::asset_key`]) and returns its key.
    pub fn add_asset(
        &mut self,
        bytes: Vec<u8>,
        mime: impl Into<String>,
        orig_url: Option<String>,
    ) -> String {
        let hash = Self::asset_key(&bytes, |k| self.assets.get(k).is_some_and(|b| *b != bytes));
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
                        extra: Default::default(),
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
            // Stored as gzip only within the readers' inflate ratio (SCHEMA.md §1): bytes that
            // compress better than that are stored as they are.
            let gz = if compressible_mime(&entry.mime) { Some(gzip(raw)?) } else { None };
            let data: &[u8] = match &gz {
                Some(gz) if (raw.len() as u64) <= MAX_INFLATE_RATIO * gz.len() as u64 => {
                    entry.enc = Some(ENC_GZIP.into());
                    gz
                }
                _ => {
                    entry.enc = None;
                    raw
                }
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
        self.encode_as(default_encoding())
    }

    /// [`encode`](Self::encode) with the timeline stored as `encoding`. JSON that the structured
    /// encoding cannot hold within the readers' limits is stored as JSON.
    pub fn encode_as(&self, encoding: TimelineEncoding) -> Result<Vec<u8>> {
        let mut doc_clone = self.doc.clone();
        let mut css = BTreeMap::new();
        for_each_sheet_text(&mut doc_clone, |v| {
            externalize(v, &mut |text| {
                let other = |k: &str| [css.get(k), self.assets.get(k)].into_iter().flatten().any(|b| b != text.as_bytes());
                let hash = Self::asset_key(text.as_bytes(), other);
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
                extra: self.sheet_asset_extra.get(hash).cloned().unwrap_or_default(),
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

        // A DOM deeper than the format's limit is clipped, never refused (SCHEMA.md §1).
        crate::depth::DepthClamp::events(&mut doc_clone.events);
        let json_bytes = serde_json::to_vec(&doc_clone)?;
        // Write nothing a reader would reject.
        check_json_depth(&json_bytes)?;
        let structured = match encoding {
            TimelineEncoding::Structured => crate::timeline::encode(&json_bytes),
            TimelineEncoding::Json => None,
        };
        let structured = match structured {
            Some(columns) => Some(gzip_section(&columns, Compression::best())?),
            None => None,
        };
        let structured = structured.filter(|gz| json_bytes.len() as u64 <= MAX_TIMELINE_RATIO * gz.len() as u64);
        let mut flags = self.flags & FLAG_SANITIZED;
        let meta_gz = match structured {
            Some(gz) => {
                flags |= FLAG_STRUCTURED;
                gz
            }
            None => gzip_section(&json_bytes, Compression::default())?,
        };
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

    /// [`decode`](Self::decode) with an explicit inflate cap for the whole file (SCHEMA.md §1).
    /// Every gzip member (the JSON section, each gzip asset) declares its size in its trailer; it
    /// must fit `min(64 × compressed, what is left of the cap)`, and inflation stops as soon as it
    /// produces more than it declared. Asset ranges must lie in the pack and must not overlap,
    /// checked before any asset is inflated.
    pub fn decode_with_limit(bytes: &[u8], max_inflate_bytes: u64) -> Result<Self> {
        if bytes.len() < HEADER_LEN {
            return Err(DcastError::TruncatedHeader(bytes.len()));
        }
        if &bytes[0..8] != MAGIC {
            return Err(DcastError::InvalidMagic);
        }
        let meta_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let flags = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        let unknown = flags & FLAGS_MUST_UNDERSTAND & !FLAGS_UNDERSTOOD;
        if unknown != 0 {
            return Err(DcastError::UnsupportedFeature { bits: unknown });
        }
        let available = bytes.len() - HEADER_LEN;
        if meta_len > available {
            return Err(DcastError::TruncatedMeta {
                meta_len,
                available,
            });
        }
        let gz_slice = &bytes[HEADER_LEN..HEADER_LEN + meta_len];
        let asset_pack = &bytes[HEADER_LEN + meta_len..];

        let (json_bytes, mut budget) = section_json(gz_slice, flags, max_inflate_bytes)?;
        let mut doc = parse_document(&json_bytes)?;
        if doc.v != FORMAT_VERSION {
            return Err(DcastError::UnsupportedVersion(doc.v));
        }
        doc.upgrade_index_only_markers();

        let ranges = asset_ranges(&doc.assets, asset_pack.len())?;
        let mut assets = HashMap::with_capacity(doc.assets.len());
        for (key, entry) in &doc.assets {
            let stored = &asset_pack[ranges[key.as_str()].clone()];
            let raw = match entry.enc.as_deref() {
                None => stored.to_vec(),
                Some(ENC_GZIP) => {
                    let out = inflate(stored, budget, |declared, limit| {
                        DcastError::AssetInflateLimit { key: key.clone(), declared, limit }
                    })?;
                    budget -= out.len() as u64;
                    out
                }
                Some(other) => return Err(DcastError::UnknownEncoding { key: key.clone(), enc: other.into() }),
            };
            assets.insert(key.clone(), raw);
        }
        let sheet_asset_extra = inline_sheet_texts(&mut doc, &mut assets, &json_bytes);

        Ok(Self { doc, assets, flags, sheet_asset_extra })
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

    /// Removes the assets the timeline does not reference (which `encode` leaves out anyway);
    /// returns how many.
    pub fn drop_unreferenced(&mut self) -> Result<usize> {
        // The table lists every asset: being in it is not a reference.
        let mut table = std::mem::take(&mut self.doc.assets);
        let kept = referenced_closure(&self.doc, &table, &self.assets, &BTreeMap::new());
        let before = table.len();
        if let Ok(kept) = &kept {
            table.retain(|k, _| kept.contains(k));
        }
        self.doc.assets = table;
        let kept = kept?;
        self.assets.retain(|k, _| kept.contains(k));
        Ok(before - self.doc.assets.len())
    }

    /// Total raw byte size of all binary assets in memory.
    pub fn total_asset_bytes(&self) -> usize {
        self.assets.values().map(|v| v.len()).sum()
    }
}

/// The document's JSON text of a `.dcast` file, exactly as its writer had it, whichever way it
/// is stored.
pub fn document_json(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.len() < HEADER_LEN {
        return Err(DcastError::TruncatedHeader(bytes.len()));
    }
    let word = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    let (meta_len, available) = (word(8) as usize, bytes.len() - HEADER_LEN);
    if meta_len > available {
        return Err(DcastError::TruncatedMeta { meta_len, available });
    }
    Ok(section_json(&bytes[HEADER_LEN..HEADER_LEN + meta_len], word(12), MAX_JSON_BYTES)?.0)
}

/// The JSON of a stored section, and what is left of the inflate cap after it (SCHEMA.md §1).
fn section_json(gz: &[u8], flags: u32, cap: u64) -> Result<(Vec<u8>, u64)> {
    let section = inflate(gz, cap, |declared, limit| DcastError::InflateLimit { declared, limit })?;
    let left = cap - section.len() as u64;
    if flags & FLAG_STRUCTURED == 0 {
        return Ok((section, left));
    }
    let json = crate::timeline::decode(&section, left.min(MAX_TIMELINE_RATIO * gz.len() as u64))?;
    let left = left - json.len() as u64;
    Ok((json, left))
}

/// What in a text can name an asset: every run of exactly 16 or 64 lowercase hex digits.
pub fn asset_keys(text: &[u8]) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < text.len() {
            let run = text[i..].iter().take_while(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b)).count();
            let at = i;
            i += run.max(1);
            if run == 16 || run == 64 {
                return Some(at..at + run);
            }
        }
        None
    })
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
        for r in asset_keys(bytes) {
            let key = String::from_utf8_lossy(&bytes[r]).into_owned();
            if table.contains_key(&key) && kept.insert(key.clone()) {
                todo.push(key);
            }
        }
    };
    scan(&serde_json::to_vec(doc)?, &mut kept, &mut todo);
    while let Some(key) = todo.pop() {
        let text = table.get(&key).is_some_and(|e| compressible_mime(&e.mime) && !e.mime.starts_with("font/"));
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

/// Parses a document's JSON text. Deep DOMs nest two JSON levels per DOM level, so serde_json's
/// recursion limit (128) is too low; the depth is bounded by [`MAX_JSON_DEPTH`] instead, checked
/// before the recursive parse. The parse needs over 2 KB of stack per DOM level natively, so it
/// runs on a growable stack there (any thread can read any valid file); WebAssembly can't grow
/// its stack, and the depth limit is what keeps it in bounds.
pub fn parse_document(json: &[u8]) -> Result<DcastDocument> {
    parse_json(json)
}

/// [`parse_document`] for any part of a document (an event, a value): the one way recording
/// JSON is parsed, with the same depth bound and stack.
pub fn parse_json<T: serde::de::DeserializeOwned>(json: &[u8]) -> Result<T> {
    check_json_depth(json)?;
    let mut de = serde_json::Deserializer::from_slice(json);
    de.disable_recursion_limit();
    #[cfg(not(target_arch = "wasm32"))]
    let x = T::deserialize(serde_stacker::Deserializer::new(&mut de))?;
    #[cfg(target_arch = "wasm32")]
    let x = T::deserialize(&mut de)?;
    Ok(x)
}

/// Rejects JSON text that nests arrays/objects deeper than [`MAX_JSON_DEPTH`] (one pass, no
/// recursion; brackets inside strings don't count).
fn check_json_depth(json: &[u8]) -> Result<()> {
    let (mut depth, mut in_str, mut esc) = (0usize, false, false);
    for &b in json {
        if in_str {
            match b {
                _ if esc => esc = false,
                b'\\' => esc = true,
                b'"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'[' | b'{' => {
                depth += 1;
                if depth > MAX_JSON_DEPTH {
                    return Err(DcastError::JsonTooDeep { limit: MAX_JSON_DEPTH });
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(())
}

/// Inflates one gzip member to at most `min(cap, 64 × compressed)` bytes. The trailer's ISIZE
/// must fit the limit, and inflation stops one byte past it; `over(size, limit)` is the error.
fn inflate(gz: &[u8], cap: u64, over: impl Fn(u64, u64) -> DcastError) -> Result<Vec<u8>> {
    let limit = cap.min(MAX_INFLATE_RATIO.saturating_mul(gz.len() as u64));
    let declared = match gz.len() {
        n if n >= 18 => u64::from(u32::from_le_bytes(gz[n - 4..].try_into().unwrap())),
        _ => u64::MAX,
    };
    if declared > limit {
        return Err(over(declared, limit));
    }
    let mut out = Vec::with_capacity(declared as usize);
    GzDecoder::new(gz).take(declared + 1).read_to_end(&mut out)?;
    if out.len() as u64 != declared {
        return Err(over(out.len() as u64, declared));
    }
    Ok(out)
}

/// The pack range of every asset, checked: each lies inside the pack and no two overlap
/// (empty ranges never overlap). A file whose entries share bytes is malformed: one stored
/// blob read as many assets multiplies what a reader inflates.
fn asset_ranges(
    table: &BTreeMap<String, AssetEntry>,
    pack_len: usize,
) -> Result<HashMap<&str, std::ops::Range<usize>>> {
    let mut ranges = HashMap::with_capacity(table.len());
    for (key, e) in table {
        let end = e.off.checked_add(e.len).filter(|&end| end <= pack_len as u64);
        let Some(end) = end else {
            return Err(DcastError::AssetOutOfBounds { key: key.clone(), off: e.off, len: e.len, pack_len });
        };
        ranges.insert(key.as_str(), e.off as usize..end as usize);
    }
    let mut sorted: Vec<(&str, &std::ops::Range<usize>)> = ranges.iter().map(|(k, r)| (*k, r)).filter(|(_, r)| !r.is_empty()).collect();
    sorted.sort_by_key(|(_, r)| (r.start, r.end));
    for w in sorted.windows(2) {
        let ((prev, p), (key, r)) = (w[0], w[1]);
        if r.start < p.end {
            let e = &table[key];
            return Err(DcastError::AssetRangeOverlap { key: key.into(), other: prev.into(), off: e.off, len: e.len });
        }
    }
    Ok(ranges)
}

/// Resolves stylesheet text references to their text. The assets used only that way leave the
/// archive (`encode` makes them again from the text, which edits may have changed); a missing
/// or non-UTF-8 asset leaves its reference in place (`verify` reports it).
/// Returns the unknown fields of the asset entries it removed.
fn inline_sheet_texts(doc: &mut DcastDocument, assets: &mut HashMap<String, Vec<u8>>, json: &[u8]) -> BTreeMap<String, Extra> {
    let mut uses: HashMap<String, usize> = HashMap::new();
    for_each_sheet_text(doc, |v| {
        let Some(hash) = sheet_text_ref(v).map(str::to_owned) else { return };
        if let Some(text) = assets.get(&hash).and_then(|b| std::str::from_utf8(b).ok()) {
            *v = text.to_owned();
            *uses.entry(hash).or_default() += 1;
        }
    });
    let mut extra = BTreeMap::new();
    if uses.is_empty() {
        return extra;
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
            if let Some(e) = doc.assets.remove(&hash).filter(|e| !e.extra.is_empty()) {
                extra.insert(hash, e.extra);
            }
        }
    }
    extra
}

/// The JSON section's gzip member. What compresses past the readers' inflate ratio (SCHEMA.md §1)
/// is written as stored blocks instead.
fn gzip_section(raw: &[u8], level: Compression) -> Result<Vec<u8>> {
    let mut gz = GzEncoder::new(Vec::with_capacity(raw.len() / 4 + 64), level);
    gz.write_all(raw)?;
    let out = gz.finish()?;
    if raw.len() as u64 <= MAX_INFLATE_RATIO * out.len() as u64 {
        return Ok(out);
    }
    let mut gz = GzEncoder::new(Vec::with_capacity(raw.len() + 1024), Compression::none());
    gz.write_all(raw)?;
    Ok(gz.finish()?)
}

/// Deterministic gzip (no timestamp or name in the header): the same bytes encode the same.
fn gzip(raw: &[u8]) -> Result<Vec<u8>> {
    let mut gz = GzEncoder::new(Vec::with_capacity(raw.len() / 4 + 64), Compression::default());
    gz.write_all(raw)?;
    Ok(gz.finish()?)
}
