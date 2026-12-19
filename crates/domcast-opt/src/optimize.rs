use crate::strings::rewrite_document_strings;
use crate::font::{collect_used_codepoints, is_font_asset, subset_font};
use domcast_format::{
    AssetEntry, DcastArchive, DcastDocument, DcastEvent, EventPayload, KfEvent, Result, asset_keys, reconstruct_at,
};
use image::codecs::webp::WebPEncoder;
use image::{ExtendedColorType, ImageFormat};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Cursor;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OptimizeOpts {
    /// Target WebP quality hint (0..=100). Current pure-Rust encoder uses lossless WebP and keeps strictly smaller results.
    pub webp_quality: u8,
    /// Interval in milliseconds for periodic keyframe rebalancing (`0` disables).
    pub keyframe_every_ms: u64,
    /// Enable native Rust Unicode font subsetting.
    pub subset_fonts: bool,
    /// Transcode raster PNG/JPEG assets to WebP when smaller.
    pub transcode_webp: bool,
    /// Pack `data:` URLs as assets (files written before the recorder did).
    pub migrate_data_urls: bool,
}

impl Default for OptimizeOpts {
    fn default() -> Self {
        Self {
            webp_quality: 82,
            keyframe_every_ms: 5000,
            subset_fonts: true,
            transcode_webp: true,
            migrate_data_urls: true,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptimizeStats {
    pub assets_before: usize,
    pub assets_after: usize,
    pub asset_bytes_before: usize,
    pub asset_bytes_after: usize,
    pub deduped_assets: usize,
    pub gc_removed_assets: usize,
    pub webp_converted: usize,
    pub webp_bytes_saved: i64,
    pub fonts_subsetted: usize,
    pub font_bytes_saved: i64,
    pub keyframes_inserted: usize,
    pub data_urls_migrated: usize,
}

/// Optimizes a `.dcast` archive:
/// - garbage-collects unreferenced assets & deduplicates by SHA-256
/// - transcodes PNG/JPEG raster assets to WebP when smaller
/// - subsets TTF/OTF/WOFF1/WOFF2 font assets to the characters the recording can draw
/// - rebalances periodic keyframes for O(1) backward seeking
/// - re-runs the zero-trust sanitizer so output is guaranteed clean
pub fn optimize(archive: &DcastArchive, opts: &OptimizeOpts) -> Result<(DcastArchive, OptimizeStats)> {
    let mut out = archive.clone();
    let mut stats = OptimizeStats {
        assets_before: out.doc.assets.len(),
        asset_bytes_before: out.total_asset_bytes(),
        ..Default::default()
    };

    // 0. `data:` URLs become assets (SCHEMA.md §2), as the recorder writes them now.
    if opts.migrate_data_urls {
        stats.data_urls_migrated = crate::lean::migrate_data_urls(&mut out);
    }

    // Every font stays: the recorder packs the ones the browser loaded, and it loads a face only
    // when text needs it. Which fonts are used is recorded, never judged from the CSS.

    // Interaction pseudo-classes (`:hover`, ...) stay as written: the player maps them onto the
    // recorded state at replay (SCHEMA §5).

    // 1. Garbage-collect unreferenced assets.
    let gc1 = out.drop_unreferenced()?;
    stats.gc_removed_assets += gc1;

    // 2. SHA-256 deduplicate remaining assets (in case identical bytes exist under different keys).
    let (dedup_count, dedup_map) = dedup_assets_by_sha256(&mut out);
    stats.deduped_assets += dedup_count;
    if !dedup_map.is_empty() {
        follow_assets(&mut out.doc, &dedup_map)?;
    }

    // 3. Transcode PNG/JPEG raster assets to WebP when strictly smaller.
    let mut replace_map: HashMap<String, String> = HashMap::new();
    if opts.transcode_webp {
        let keys: Vec<String> = out.doc.assets.keys().cloned().collect();
        for key in keys {
            let Some(entry) = out.doc.assets.get(&key).cloned() else {
                continue;
            };
            let Some(orig_bytes) = out.assets.get(&key).cloned() else {
                continue;
            };
            if is_font_asset(&orig_bytes, &entry.mime) {
                continue;
            }
            if let Some(webp_bytes) = transcode_raster_to_webp(&orig_bytes, &entry.mime)
                && webp_bytes.len() < orig_bytes.len()
            {
                let saved = orig_bytes.len() as i64 - webp_bytes.len() as i64;
                let new_hash = out.add_asset(webp_bytes, "image/webp", entry.orig_url);
                if new_hash != key {
                    replace_map.insert(key, new_hash);
                }
                stats.webp_converted += 1;
                stats.webp_bytes_saved += saved;
            }
        }
        if !replace_map.is_empty() {
            follow_assets(&mut out.doc, &replace_map)?;
            replace_map.clear();
        }
    }

    // 4. Native Rust Unicode font subsetting.
    if opts.subset_fonts {
        let used_chars = collect_used_codepoints(&out.doc);
        let keys: Vec<String> = out.doc.assets.keys().cloned().collect();
        for key in keys {
            let Some(entry) = out.doc.assets.get(&key).cloned() else {
                continue;
            };
            let Some(orig_bytes) = out.assets.get(&key).cloned() else {
                continue;
            };
            if !is_font_asset(&orig_bytes, &entry.mime) {
                continue;
            }
            if let Some((sub_bytes, new_mime)) = subset_font(&orig_bytes, &entry.mime, &used_chars) {
                let saved = orig_bytes.len() as i64 - sub_bytes.len() as i64;
                let new_hash = out.add_asset(sub_bytes, new_mime, entry.orig_url);
                if new_hash != key {
                    replace_map.insert(key, new_hash);
                }
                stats.fonts_subsetted += 1;
                stats.font_bytes_saved += saved;
            }
        }
        if !replace_map.is_empty() {
            follow_assets(&mut out.doc, &replace_map)?;
        }
    }

    // 5. Second GC pass to drop old pre-transcode / pre-subset assets.
    let gc2 = out.drop_unreferenced()?;
    stats.gc_removed_assets += gc2;

    // 6. Rebalance periodic keyframes for O(1) backward seek.
    if opts.keyframe_every_ms > 0 {
        stats.keyframes_inserted = rebalance_keyframes(&mut out.doc, opts.keyframe_every_ms)?;
    }

    // 7. Re-run sanitizer so output is guaranteed clean.
    out.sanitize();
    out.rebuild_asset_offsets()?;

    stats.assets_after = out.doc.assets.len();
    stats.asset_bytes_after = out.total_asset_bytes();
    Ok((out, stats))
}

/// Lossless WebP only where the browser draws the same pixels from it: an opaque PNG with no
/// colour space other than sRGB. A JPEG decodes differently in Chrome than here (IDCT), a
/// colour-managed PNG (iCCP/cHRM/gAMA without sRGB) loses its profile, and translucent pixels
/// round differently through premultiplied alpha (measured: 1,312 px on a stripe.com hero).
fn transcode_raster_to_webp(bytes: &[u8], mime: &str) -> Option<Vec<u8>> {
    let _ = mime;
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || !png_is_plain_srgb(bytes) {
        return None;
    }
    let img = image::load_from_memory_with_format(bytes, ImageFormat::Png).ok()?;
    if img.color().has_alpha() && img.to_rgba8().pixels().any(|p| p.0[3] != 255) {
        return None;
    }
    let w = img.width();
    let h = img.height();
    let mut out = Cursor::new(Vec::new());
    let encoder = WebPEncoder::new_lossless(&mut out);

    let encoded = if img.color().has_alpha() {
        let rgba = img.to_rgba8();
        encoder.encode(rgba.as_raw(), w, h, ExtendedColorType::Rgba8)
    } else {
        let rgb = img.to_rgb8();
        encoder.encode(rgb.as_raw(), w, h, ExtendedColorType::Rgb8)
    };
    encoded.ok()?;
    Some(out.into_inner())
}

/// A PNG whose chunks name no colour space other than sRGB.
fn png_is_plain_srgb(b: &[u8]) -> bool {
    let (mut i, mut srgb, mut gama, mut other) = (8usize, false, false, false);
    while i + 8 <= b.len() {
        let len = u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize;
        match &b[i + 4..i + 8] {
            b"sRGB" => srgb = true,
            b"gAMA" => gama = true,
            b"iCCP" | b"cHRM" | b"cICP" | b"mDCV" => other = true,
            b"IEND" => break,
            _ => {}
        }
        i = i.saturating_add(12).saturating_add(len);
    }
    !other && (srgb || !gama)
}

fn dedup_assets_by_sha256(archive: &mut DcastArchive) -> (usize, HashMap<String, String>) {
    let mut canonical: HashMap<String, String> = HashMap::new(); // sha256_16 -> kept_key
    let mut remap: HashMap<String, String> = HashMap::new();
    let mut new_doc_assets = std::collections::BTreeMap::<String, AssetEntry>::new();
    let mut new_raw_assets = HashMap::<String, Vec<u8>>::new();
    let mut deduped = 0usize;

    let keys: Vec<String> = archive.doc.assets.keys().cloned().collect();
    for key in keys {
        let Some(entry) = archive.doc.assets.get(&key).cloned() else {
            continue;
        };
        let Some(bytes) = archive.assets.get(&key).cloned() else {
            continue;
        };
        let hash = DcastArchive::asset_hash(&bytes);
        if let Some(kept_key) = canonical.get(&hash) {
            if kept_key != &key {
                remap.insert(key, kept_key.clone());
                deduped += 1;
            }
            continue;
        }
        canonical.insert(hash.clone(), hash.clone());
        if key != hash {
            remap.insert(key, hash.clone());
        }
        new_doc_assets.insert(hash.clone(), entry);
        new_raw_assets.insert(hash, bytes);
    }

    archive.doc.assets = new_doc_assets;
    archive.assets = new_raw_assets;
    (deduped, remap)
}

/// Renames asset keys wherever the document names them: any string, by the codec's own rule of
/// what names an asset (`domcast_format::asset_keys`), so no list of fields to keep up to date.
fn follow_assets(doc: &mut DcastDocument, renamed: &HashMap<String, String>) -> Result<()> {
    rewrite_document_strings(doc, &mut |s| {
        let mut out = String::new();
        let mut done = 0;
        for r in asset_keys(s.as_bytes()) {
            if let Some(new) = renamed.get(&s[r.clone()]) {
                out.push_str(&s[done..r.start]);
                out.push_str(new);
                done = r.end;
            }
        }
        if done > 0 {
            out.push_str(&s[done..]);
            *s = out;
        }
    })
}

/// Inserts periodic full keyframes so random backward seeks never replay more than `every_ms`.
pub fn rebalance_keyframes(doc: &mut DcastDocument, every_ms: u64) -> Result<usize> {
    if every_ms == 0 || doc.events.is_empty() {
        return Ok(0);
    }

    let first_kf_t = match doc
        .events
        .iter()
        .find(|e| matches!(e.payload, EventPayload::Kf(_)))
    {
        Some(e) => e.t,
        None => return Ok(0),
    };

    let mut insertions: Vec<(usize, DcastEvent)> = Vec::new();
    let mut last_kf_t = first_kf_t;
    let mut has_dom_change_since_kf = false;

    for (idx, ev) in doc.events.iter().enumerate() {
        if matches!(ev.payload, EventPayload::Kf(_)) {
            last_kf_t = ev.t;
            has_dom_change_since_kf = false;
            continue;
        }
        if matches!(
            ev.payload,
            EventPayload::Mut(_) | EventPayload::Css(_) | EventPayload::Inp(_) | EventPayload::Scr(_)
        ) {
            has_dom_change_since_kf = true;
        }
        // A keyframe the recorder already wrote at this time resets the run: never a duplicate.
        let kf_at_same_t = doc.events[idx + 1..]
            .iter()
            .take_while(|e| e.t == ev.t)
            .any(|e| matches!(e.payload, EventPayload::Kf(_)));
        if has_dom_change_since_kf && !kf_at_same_t && ev.t.saturating_sub(last_kf_t) >= every_ms {
            let dom = reconstruct_at(doc, ev.t)?;
            let kf_ev = DcastEvent::new(
                ev.t,
                EventPayload::Kf(KfEvent {
                    epoch: dom.epoch,
                    frame: dom.to_frame_snapshot(),
                    extra: Default::default(),
                }),
            );
            insertions.push((idx + 1, kf_ev));
            last_kf_t = ev.t;
            has_dom_change_since_kf = false;
        }
    }

    let count = insertions.len();
    for (pos, ev) in insertions.into_iter().rev() {
        doc.events.insert(pos, ev);
    }
    Ok(count)
}
