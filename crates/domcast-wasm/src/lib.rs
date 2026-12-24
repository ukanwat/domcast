//! WebAssembly bindings for the domcast toolchain (`@domcast/core`).
//!
//! Every function here is a thin adapter over `domcast-format` / `domcast-opt`, the same
//! library calls the `domcast` CLI makes, so Node and browsers run the CLI's implementation.
//! Structured values cross the boundary as JSON strings and archives as bytes; the
//! TypeScript wrapper in `packages/core` parses and types them. Error codes match the
//! CLI's `--json` error codes.
//!
//! The JS exports are split by feature so the package ships two modules from this crate:
//! `core` (everything except optimisation, small) and `opt` (font subsetting + WebP,
//! which pulls in the image and font stacks and is loaded only when used).

use domcast_format::{
    DcastArchive, DcastError, InspectAtOpts, TimelineEncoding, filter_summary_fields, inspect_at,
    inspect_diff, inspect_summary, search_timeline, verify_archive,
};
use domcast_opt::{
    EditOpts, PatchOpts, PatchSpec, compress_idle_opts, concat as concat_archives,
    edit as edit_archive, patch as patch_archive, redact_pii as redact_archive_pii,
    verify_no_pii as scan_pii,
};
#[cfg(feature = "opt")]
use domcast_opt::{OptimizeOpts, optimize_no_bigger};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
#[cfg(any(feature = "core", feature = "opt"))]
use wasm_bindgen::prelude::*;

/// A failure with the CLI's machine-readable error code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreError {
    pub code: &'static str,
    pub message: String,
}

impl CoreError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

pub type CoreResult<T> = std::result::Result<T, CoreError>;

/// An archive produced by an operation, plus its JSON report.
#[derive(Debug, Clone)]
pub struct Output {
    pub bytes: Vec<u8>,
    pub report: Value,
}

fn read(bytes: &[u8]) -> CoreResult<DcastArchive> {
    DcastArchive::decode(bytes).map_err(|e| {
        CoreError::new(e.code(), format!("Failed to decode archive: {e}"))
    })
}

fn write(archive: &DcastArchive) -> CoreResult<Vec<u8>> {
    archive
        .encode()
        .map_err(|e| CoreError::new("ENCODE_FAILED", format!("Failed to encode archive: {e}")))
}

fn options<'a, T: Deserialize<'a> + Default>(json: &'a str) -> CoreResult<T> {
    if json.trim().is_empty() {
        return Ok(T::default());
    }
    serde_json::from_str(json).map_err(|e| CoreError::new("INVALID_OPTIONS", e.to_string()))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InspectOptions {
    pub at: Option<u64>,
    pub selector: Option<String>,
    pub around: Option<u32>,
    pub depth: Option<usize>,
    pub max_chars: Option<usize>,
    pub raw: Option<bool>,
    pub fields: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchOptions {
    pub dry_run: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditOptions {
    pub trim: Option<(u64, u64)>,
    #[serde(default)]
    pub cuts: Vec<(u64, u64)>,
    pub compress_idle: Option<u64>,
    pub speed: Option<f64>,
    #[serde(default)]
    pub speed_ranges: Vec<(u64, u64, f64)>,
}

#[cfg(feature = "opt")]
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptOptions {
    pub webp_quality: Option<u8>,
    pub keyframe_every: Option<u64>,
    pub subset_fonts: Option<bool>,
    pub webp: Option<bool>,
    pub strip_provenance: Option<bool>,
}

/// Asset bytes keyed by asset hash, sorted by hash.
pub type AssetList = Vec<(String, Vec<u8>)>;

/// `{ flags, doc }` of an archive as JSON, plus its assets.
pub fn decode_doc(bytes: &[u8]) -> CoreResult<(String, AssetList)> {
    let mut archive = read(bytes)?;
    // Stylesheet-text asset entries carrying fields this version does not know stay in the
    // document (with no bytes) so they come back to `encode_doc` (SCHEMA.md §4.3).
    for (key, extra) in std::mem::take(&mut archive.sheet_asset_extra) {
        let entry = domcast_format::AssetEntry { off: 0, len: 0, mime: domcast_format::CSS_MIME.into(), orig_url: None, enc: None, extra };
        archive.doc.assets.insert(key, entry);
    }
    let json = json!({ "flags": archive.flags, "doc": archive.doc }).to_string();
    let mut assets: AssetList = archive.assets.into_iter().collect();
    assets.sort_by(|a, b| a.0.cmp(&b.0));
    Ok((json, assets))
}

/// Encodes a document and its asset bytes (keyed by asset hash) into a `.dcast` archive.
/// `json_timeline`: store the timeline as plain JSON, which readers before 1.1 read too.
pub fn encode_doc(doc_json: &str, assets: HashMap<String, Vec<u8>>, flags: u32, json_timeline: bool) -> CoreResult<Vec<u8>> {
    // The same parse as a file's JSON section: deep DOMs, within the format's depth limit.
    let doc = domcast_format::parse_document(doc_json.as_bytes()).map_err(|e| {
        let code = if matches!(e, DcastError::JsonTooDeep { .. }) { e.code() } else { "INVALID_DOCUMENT" };
        CoreError::new(code, format!("Invalid document: {e}"))
    })?;
    let mut doc = doc;
    let sheet_asset_extra = doc
        .assets
        .extract_if(.., |k, e| e.mime == domcast_format::CSS_MIME && e.len == 0 && !e.extra.is_empty() && !assets.contains_key(k))
        .map(|(k, e)| (k, e.extra))
        .collect();
    let encoding = if json_timeline { TimelineEncoding::Json } else { TimelineEncoding::Structured };
    DcastArchive { doc, assets, flags, sheet_asset_extra }
        .encode_as(encoding)
        .map_err(|e| CoreError::new("ENCODE_FAILED", format!("Failed to encode archive: {e}")))
}

/// `domcast inspect [--fields] [--at --selector --around --depth --max-chars --raw-html] --json`.
pub fn inspect_json(bytes: &[u8], opts_json: &str) -> CoreResult<String> {
    let archive = read(bytes)?;
    let opts: InspectOptions = options(opts_json)?;
    let Some(t_ms) = opts.at else {
        let summary = inspect_summary(&archive.doc);
        let value = match opts.fields {
            Some(fields) => filter_summary_fields(&summary, &fields),
            None => serde_json::to_value(&summary).unwrap_or(Value::Null),
        };
        return Ok(value.to_string());
    };
    let defaults = InspectAtOpts::default();
    let at_opts = InspectAtOpts {
        selector: opts.selector.clone(),
        around: opts.around,
        depth: opts.depth.unwrap_or(defaults.depth),
        raw_html: opts.raw.unwrap_or(false),
        max_chars: opts.max_chars.unwrap_or(defaults.max_chars),
    };
    let res = inspect_at(&archive.doc, t_ms, &at_opts).map_err(|e| match e {
        DcastError::InvalidSelector(msg) => CoreError::new("INVALID_SELECTOR", msg),
        DcastError::NoKeyframe { .. } => CoreError::new("NO_KEYFRAME", e.to_string()),
        other => CoreError::new("INSPECT_FAILED", other.to_string()),
    })?;
    if let Some(sel) = &opts.selector
        && !res.has_nodes()
    {
        return Err(CoreError::new(
            "SELECTOR_NOT_FOUND",
            format!("Selector '{sel}' matched 0 nodes at {:.2}s", t_ms as f64 / 1000.0),
        ));
    }
    Ok(serde_json::to_string(&res).unwrap_or_default())
}

/// `domcast inspect --search <query> --json`.
pub fn search_json(bytes: &[u8], query: &str) -> CoreResult<String> {
    let archive = read(bytes)?;
    Ok(serde_json::to_string(&search_timeline(&archive.doc, query)).unwrap_or_default())
}

/// Ranges are `start <= end`, as the CLI's `start..end` arguments require.
fn check_range(start: u64, end: u64) -> CoreResult<()> {
    if start > end {
        return Err(CoreError::new(
            "INVALID_RANGE",
            format!("Invalid range {start}ms..{end}ms: start ({start}ms) > end ({end}ms)"),
        ));
    }
    Ok(())
}

/// `domcast inspect --diff <from>..<to> --json`.
pub fn diff_json(bytes: &[u8], from_ms: u64, to_ms: u64) -> CoreResult<String> {
    check_range(from_ms, to_ms)?;
    let archive = read(bytes)?;
    let diff = inspect_diff(&archive.doc, from_ms, to_ms)
        .map_err(|e| CoreError::new("DIFF_FAILED", e.to_string()))?;
    Ok(serde_json::to_string(&diff).unwrap_or_default())
}

/// `domcast patch --spec <rules>`; the report is the CLI's `report` field.
pub fn patch_bytes(bytes: &[u8], spec_json: &str, opts_json: &str) -> CoreResult<Output> {
    let mut archive = read(bytes)?;
    let spec: PatchSpec = serde_json::from_str(spec_json)
        .map_err(|e| CoreError::new("INVALID_SPEC", format!("Invalid patch spec: {e}")))?;
    let opts: PatchOptions = options(opts_json)?;
    let dry_run = opts.dry_run.unwrap_or(false);
    let report = patch_archive(&mut archive, &spec, &PatchOpts { dry_run })
        .map_err(|e| CoreError::new("INVALID_PATCH", e.to_string()))?;
    let out = if dry_run { Vec::new() } else { write(&archive)? };
    Ok(Output {
        bytes: out,
        report: serde_json::to_value(&report).unwrap_or(Value::Null),
    })
}

/// Redacts every email, JWT, API key, and Luhn-valid card number with `[REDACTED]`.
pub fn redact_pii_bytes(bytes: &[u8]) -> CoreResult<Output> {
    let mut archive = read(bytes)?;
    let report =
        redact_archive_pii(&mut archive).map_err(|e| CoreError::new("INVALID_PATCH", e.to_string()))?;
    Ok(Output {
        bytes: write(&archive)?,
        report: serde_json::to_value(&report).unwrap_or(Value::Null),
    })
}

/// Residual PII findings (`patch --verify-no-pii` fails when non-empty).
pub fn verify_no_pii_json(bytes: &[u8]) -> CoreResult<String> {
    let archive = read(bytes)?;
    let findings = scan_pii(&archive);
    Ok(json!({ "ok": findings.is_empty(), "findings": findings }).to_string())
}

/// `domcast edit --trim --cut --compress-idle --speed`; reports `duration_ms`.
pub fn edit_bytes(bytes: &[u8], opts_json: &str) -> CoreResult<Output> {
    let archive = read(bytes)?;
    let opts: EditOptions = options(opts_json)?;
    for &(s, e) in opts.trim.iter().chain(&opts.cuts) {
        check_range(s, e)?;
    }
    for &(s, e, _) in &opts.speed_ranges {
        check_range(s, e)?;
    }
    let edit_opts = EditOpts {
        trim: opts.trim,
        cuts: opts.cuts,
        compress_idle: opts.compress_idle.map(compress_idle_opts),
        speed: opts.speed,
        speed_ranges: opts.speed_ranges,
        audio_additions: Vec::new(),
    };
    let edited = edit_archive(&archive, &edit_opts)
        .map_err(|e| CoreError::new("EDIT_FAILED", e.to_string()))?;
    Ok(Output {
        bytes: write(&edited)?,
        report: json!({ "duration_ms": edited.doc.computed_duration_ms() }),
    })
}

/// `domcast concat`; reports `duration_ms`, `pages`, and `inputs`.
pub fn concat_bytes(inputs: &[Vec<u8>]) -> CoreResult<Output> {
    let archives = inputs.iter().map(|b| read(b)).collect::<CoreResult<Vec<_>>>()?;
    let merged =
        concat_archives(archives).map_err(|e| CoreError::new("CONCAT_FAILED", e.to_string()))?;
    Ok(Output {
        bytes: write(&merged)?,
        report: json!({
            "inputs": inputs.len(),
            "duration_ms": merged.doc.computed_duration_ms(),
            "pages": merged.doc.meta.pages.len(),
        }),
    })
}

/// `domcast verify --json` without `--browser`.
pub fn verify_json(bytes: &[u8]) -> CoreResult<String> {
    let archive = read(bytes)?;
    Ok(serde_json::to_string(&verify_archive(&archive)).unwrap_or_default())
}

/// `domcast opt`; reports the CLI's `stats`.
#[cfg(feature = "opt")]
pub fn opt_bytes(bytes: &[u8], opts_json: &str) -> CoreResult<Output> {
    let archive = read(bytes)?;
    let opts: OptOptions = options(opts_json)?;
    let defaults = OptimizeOpts::default();
    let opt_opts = OptimizeOpts {
        webp_quality: opts.webp_quality.unwrap_or(defaults.webp_quality),
        keyframe_every_ms: opts.keyframe_every.unwrap_or(defaults.keyframe_every_ms),
        subset_fonts: opts.subset_fonts.unwrap_or(true),
        transcode_webp: opts.webp.unwrap_or(true),
        ..defaults
    };
    // As `domcast opt`: never bigger than the input (or, with provenance stripped, than the
    // stripped input).
    let mut archive = archive;
    let strip = opts.strip_provenance.unwrap_or(false);
    if strip {
        for entry in archive.doc.assets.values_mut() {
            entry.orig_url = None;
        }
    }
    let lean = optimize_no_bigger(&archive, (!strip).then_some(bytes), &opt_opts)
        .map_err(|e| CoreError::new("OPT_FAILED", e.to_string()))?;
    Ok(Output {
        report: serde_json::to_value(&lean.stats).unwrap_or(Value::Null),
        bytes: lean.bytes,
    })
}

// ---------------------------------------------------------------------------
// JS boundary
// ---------------------------------------------------------------------------

#[cfg(any(feature = "core", feature = "opt"))]
fn js_err(e: CoreError) -> JsValue {
    let err = js_sys::Error::new(&e.message);
    let _ = js_sys::Reflect::set(&err, &"code".into(), &e.code.into());
    err.into()
}

#[cfg(any(feature = "core", feature = "opt"))]
fn js_output(out: Output) -> JsValue {
    let obj = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&obj, &"bytes".into(), &js_sys::Uint8Array::from(&out.bytes[..]));
    let _ = js_sys::Reflect::set(&obj, &"report".into(), &out.report.to_string().into());
    obj.into()
}

#[cfg(any(feature = "core", feature = "opt"))]
type JsResult<T> = std::result::Result<T, JsValue>;

/// Returns `{ flags, doc: string, assets: [hash, Uint8Array][] }`.
#[cfg(feature = "core")]
#[wasm_bindgen(js_name = decode)]
pub fn wasm_decode(bytes: &[u8]) -> JsResult<JsValue> {
    let (doc, pairs) = decode_doc(bytes).map_err(js_err)?;
    let assets = js_sys::Array::new();
    for (k, v) in pairs {
        let pair = js_sys::Array::new();
        pair.push(&k.into());
        pair.push(&js_sys::Uint8Array::from(&v[..]));
        assets.push(&pair);
    }
    let obj = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&obj, &"json".into(), &doc.into());
    let _ = js_sys::Reflect::set(&obj, &"assets".into(), &assets);
    Ok(obj.into())
}

/// `assets` is an array of `[hash, Uint8Array]` pairs.
#[cfg(feature = "core")]
#[wasm_bindgen(js_name = encode)]
pub fn wasm_encode(doc_json: &str, assets: js_sys::Array, flags: u32, json_timeline: bool) -> JsResult<Vec<u8>> {
    let mut map = HashMap::new();
    for pair in assets.iter() {
        let pair = js_sys::Array::from(&pair);
        let key = pair
            .get(0)
            .as_string()
            .ok_or_else(|| js_err(CoreError::new("INVALID_OPTIONS", "asset key must be a string")))?;
        map.insert(key, js_sys::Uint8Array::new(&pair.get(1)).to_vec());
    }
    encode_doc(doc_json, map, flags, json_timeline).map_err(js_err)
}

#[cfg(feature = "core")]
#[wasm_bindgen(js_name = inspect)]
pub fn wasm_inspect(bytes: &[u8], opts_json: &str) -> JsResult<String> {
    inspect_json(bytes, opts_json).map_err(js_err)
}

#[cfg(feature = "core")]
#[wasm_bindgen(js_name = search)]
pub fn wasm_search(bytes: &[u8], query: &str) -> JsResult<String> {
    search_json(bytes, query).map_err(js_err)
}

#[cfg(feature = "core")]
#[wasm_bindgen(js_name = diff)]
pub fn wasm_diff(bytes: &[u8], from_ms: f64, to_ms: f64) -> JsResult<String> {
    diff_json(bytes, ms(from_ms)?, ms(to_ms)?).map_err(js_err)
}

#[cfg(feature = "core")]
#[wasm_bindgen(js_name = patch)]
pub fn wasm_patch(bytes: &[u8], spec_json: &str, opts_json: &str) -> JsResult<JsValue> {
    patch_bytes(bytes, spec_json, opts_json).map(js_output).map_err(js_err)
}

#[cfg(feature = "core")]
#[wasm_bindgen(js_name = redactPii)]
pub fn wasm_redact_pii(bytes: &[u8]) -> JsResult<JsValue> {
    redact_pii_bytes(bytes).map(js_output).map_err(js_err)
}

#[cfg(feature = "core")]
#[wasm_bindgen(js_name = verifyNoPii)]
pub fn wasm_verify_no_pii(bytes: &[u8]) -> JsResult<String> {
    verify_no_pii_json(bytes).map_err(js_err)
}

#[cfg(feature = "core")]
#[wasm_bindgen(js_name = edit)]
pub fn wasm_edit(bytes: &[u8], opts_json: &str) -> JsResult<JsValue> {
    edit_bytes(bytes, opts_json).map(js_output).map_err(js_err)
}

/// `inputs` is an array of `Uint8Array`s in playback order.
#[cfg(feature = "core")]
#[wasm_bindgen(js_name = concat)]
pub fn wasm_concat(inputs: js_sys::Array) -> JsResult<JsValue> {
    let bytes: Vec<Vec<u8>> = inputs
        .iter()
        .map(|v| js_sys::Uint8Array::new(&v).to_vec())
        .collect();
    concat_bytes(&bytes).map(js_output).map_err(js_err)
}

#[cfg(feature = "core")]
#[wasm_bindgen(js_name = verify)]
pub fn wasm_verify(bytes: &[u8]) -> JsResult<String> {
    verify_json(bytes).map_err(js_err)
}

#[cfg(feature = "opt")]
#[wasm_bindgen(js_name = opt)]
pub fn wasm_opt(bytes: &[u8], opts_json: &str) -> JsResult<JsValue> {
    opt_bytes(bytes, opts_json).map(js_output).map_err(js_err)
}

#[cfg(feature = "core")]
fn ms(v: f64) -> JsResult<u64> {
    if v.is_finite() && v >= 0.0 && v.fract() == 0.0 {
        Ok(v as u64)
    } else {
        Err(js_err(CoreError::new(
            "INVALID_RANGE",
            format!("timestamp must be a non-negative integer of milliseconds, got {v}"),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_carry_cli_codes() {
        assert_eq!(inspect_json(b"nope", "").unwrap_err().code, "INVALID_DCAST");
        assert_eq!(check_range(5, 1).unwrap_err().code, "INVALID_RANGE");
        assert!(check_range(1, 1).is_ok());
        assert_eq!(
            options::<InspectOptions>(r#"{"bogus":1}"#).err().map(|e| e.code),
            Some("INVALID_OPTIONS")
        );
    }
}
