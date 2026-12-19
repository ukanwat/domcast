use crate::css::{collect_used_font_families, prune_unused_font_faces, rewrite_css_asset_urls};
use crate::font::{collect_used_codepoints, is_font_asset, subset_font};
use domcast_format::{
    ASSET_URL_PREFIX, AssetEntry, DcastArchive, DcastDocument, DcastEvent, DomNode, EventPayload,
    KfEvent, Result, reconstruct_at,
};
use image::codecs::webp::WebPEncoder;
use image::{ExtendedColorType, ImageFormat};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::io::Cursor;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OptimizeOpts {
    /// Target WebP quality hint (0..=100). Current pure-Rust encoder uses lossless WebP and keeps strictly smaller results.
    pub webp_quality: u8,
    /// Interval in milliseconds for periodic keyframe rebalancing (`0` disables).
    pub keyframe_every_ms: u64,
    /// Enable native Rust Unicode font subsetting.
    pub subset_fonts: bool,
    /// Prune unused `@font-face` rules.
    pub prune_font_faces: bool,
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
            prune_font_faces: true,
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
    pub font_faces_pruned: usize,
    pub keyframes_inserted: usize,
    pub data_urls_migrated: usize,
}

/// Optimizes a `.dcast` archive:
/// - prunes unused `@font-face` blocks
/// - garbage-collects unreferenced assets & deduplicates by SHA-256
/// - transcodes PNG/JPEG raster assets to WebP when smaller
/// - subsets TTF/OTF/WOFF1/WOFF2 font assets to the exact rendered Unicode codepoints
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

    // 1. Prune unused @font-face rules.
    if opts.prune_font_faces {
        let used_families = collect_used_font_families(&out.doc);
        let pruned = map_all_css(&mut out.doc, |css| {
            let (rewritten, count) = prune_unused_font_faces(css, &used_families);
            (rewritten, count)
        });
        stats.font_faces_pruned = pruned;
    }

    // Interaction pseudo-classes (`:hover`, ...) stay as written: the player maps them onto the
    // recorded state at replay (SCHEMA §5).

    // 2. Garbage-collect unreferenced assets.
    let gc1 = gc_unreferenced_assets(&mut out);
    stats.gc_removed_assets += gc1;

    // 3. SHA-256 deduplicate remaining assets (in case identical bytes exist under different keys).
    let (dedup_count, dedup_map) = dedup_assets_by_sha256(&mut out);
    stats.deduped_assets += dedup_count;
    if !dedup_map.is_empty() {
        apply_asset_remap(&mut out.doc, &dedup_map);
    }

    // 4. Transcode PNG/JPEG raster assets to WebP when strictly smaller.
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
            apply_asset_remap(&mut out.doc, &replace_map);
            replace_map.clear();
        }
    }

    // 5. Native Rust Unicode font subsetting.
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
            apply_asset_remap(&mut out.doc, &replace_map);
        }
    }

    // 6. Second GC pass to drop old pre-transcode / pre-subset assets.
    let gc2 = gc_unreferenced_assets(&mut out);
    stats.gc_removed_assets += gc2;

    // 7. Rebalance periodic keyframes for O(1) backward seek.
    if opts.keyframe_every_ms > 0 {
        stats.keyframes_inserted = rebalance_keyframes(&mut out.doc, opts.keyframe_every_ms)?;
    }

    // 8. Re-run sanitizer so output is guaranteed clean.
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

/// Collects every asset hash referenced anywhere in `doc` (DOM, CSS, canvas, audio).
pub fn collect_referenced_assets(doc: &DcastDocument) -> BTreeSet<String> {
    let mut refs = BTreeSet::new();
    for track in &doc.audio {
        refs.insert(track.asset.clone());
    }
    for ev in &doc.events {
        match &ev.payload {
            EventPayload::Kf(kf) => {
                for s in &kf.frame.sheets {
                    extract_asset_hashes(&s.css, &mut refs);
                }
                extract_asset_hashes(kf.frame.fonts.as_deref().unwrap_or(""), &mut refs);
                collect_node_asset_refs(&kf.frame.tree, &mut refs);
            }
            EventPayload::Mut(m) => {
                for f in m.fonts.iter().chain(m.frame_fonts.iter().map(|(_, f)| f)) {
                    extract_asset_hashes(f, &mut refs);
                }
                for add in &m.add {
                    collect_node_asset_refs(&add.n, &mut refs);
                }
                for (_id, _name, val) in &m.attr {
                    if let Some(v) = val {
                        extract_asset_hashes(v, &mut refs);
                    }
                }
                // Text changes of <style> elements can carry asset URLs.
                for (_id, text) in &m.txt {
                    extract_asset_hashes(text, &mut refs);
                }
            }
            EventPayload::Css(c) => {
                if let Some(css) = &c.css {
                    extract_asset_hashes(css, &mut refs);
                }
                if let Some(rule) = &c.rule {
                    extract_asset_hashes(rule, &mut refs);
                }
            }
            EventPayload::Can(can) => {
                refs.insert(can.asset.clone());
            }
            EventPayload::Tile(tile) => {
                refs.extend(tile.a.clone());
            }
            _ => {}
        }
    }
    refs
}

fn collect_node_asset_refs(node: &DomNode, refs: &mut BTreeSet<String>) {
    match node {
        DomNode::Element {
            tag,
            attrs,
            children,
            ..
        } => {
            for v in attrs.values() {
                extract_asset_hashes(v, refs);
            }
            if tag.eq_ignore_ascii_case("style") {
                for c in children {
                    if let DomNode::Text { text, .. } = c {
                        extract_asset_hashes(text, refs);
                    }
                }
            }
            for c in children {
                collect_node_asset_refs(c, refs);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                collect_node_asset_refs(c, refs);
            }
        }
        DomNode::Frame { frame, .. } => {
            for s in &frame.sheets {
                extract_asset_hashes(&s.css, refs);
            }
            extract_asset_hashes(frame.fonts.as_deref().unwrap_or(""), refs);
            collect_node_asset_refs(&frame.tree, refs);
        }
        _ => {}
    }
}

fn extract_asset_hashes(s: &str, out: &mut BTreeSet<String>) {
    let mut rest = s;
    while let Some(idx) = rest.find(ASSET_URL_PREFIX) {
        let after = &rest[idx + ASSET_URL_PREFIX.len()..];
        let hash: String = after
            .chars()
            .take_while(|c| c.is_ascii_hexdigit())
            .collect();
        if !hash.is_empty() {
            out.insert(hash.clone());
        }
        rest = &after[hash.len()..];
    }
}

fn gc_unreferenced_assets(archive: &mut DcastArchive) -> usize {
    let referenced = collect_referenced_assets(&archive.doc);
    let before = archive.doc.assets.len();
    archive.doc.assets.retain(|k, _| referenced.contains(k));
    archive.assets.retain(|k, _| archive.doc.assets.contains_key(k));
    before.saturating_sub(archive.doc.assets.len())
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

fn apply_asset_remap(doc: &mut DcastDocument, hash_map: &HashMap<String, String>) {
    let url_map: HashMap<String, String> = hash_map
        .iter()
        .map(|(old, new)| (DcastArchive::asset_url(old), DcastArchive::asset_url(new)))
        .collect();

    for track in &mut doc.audio {
        if let Some(new_h) = hash_map.get(&track.asset) {
            track.asset = new_h.clone();
        }
    }

    let replace_in_str = |s: &mut String| {
        if !s.contains(ASSET_URL_PREFIX) {
            return;
        }
        for (old_url, new_url) in &url_map {
            if s.contains(old_url.as_str()) {
                *s = s.replace(old_url.as_str(), new_url.as_str());
            }
        }
    };

    for ev in &mut doc.events {
        match &mut ev.payload {
            EventPayload::Kf(kf) => {
                for s in &mut kf.frame.sheets {
                    s.css = rewrite_css_asset_urls(&s.css, &url_map);
                }
                if let Some(f) = kf.frame.fonts.as_mut() {
                    *f = rewrite_css_asset_urls(f, &url_map);
                }
                remap_node_urls(&mut kf.frame.tree, &url_map, &replace_in_str);
            }
            EventPayload::Mut(m) => {
                for f in m.fonts.iter_mut().chain(m.frame_fonts.iter_mut().map(|(_, f)| f)) {
                    *f = rewrite_css_asset_urls(f, &url_map);
                }
                for add in &mut m.add {
                    remap_node_urls(&mut add.n, &url_map, &replace_in_str);
                }
                for (_id, name, val) in &mut m.attr {
                    if let Some(v) = val {
                        if name.eq_ignore_ascii_case("style") {
                            *v = rewrite_css_asset_urls(v, &url_map);
                        } else {
                            replace_in_str(v);
                        }
                    }
                }
            }
            EventPayload::Css(c) => {
                if let Some(css) = c.css.as_mut() {
                    *css = rewrite_css_asset_urls(css, &url_map);
                }
                if let Some(rule) = c.rule.as_mut() {
                    *rule = rewrite_css_asset_urls(rule, &url_map);
                }
            }
            EventPayload::Can(can) => {
                if let Some(new_h) = hash_map.get(&can.asset) {
                    can.asset = new_h.clone();
                }
            }
            EventPayload::Tile(tile) => {
                if let Some(new_h) = tile.a.as_ref().and_then(|a| hash_map.get(a)) {
                    tile.a = Some(new_h.clone());
                }
            }
            _ => {}
        }
    }
}

fn remap_node_urls(
    node: &mut DomNode,
    url_map: &HashMap<String, String>,
    replace_in_str: &impl Fn(&mut String),
) {
    match node {
        DomNode::Element {
            tag,
            attrs,
            children,
            ..
        } => {
            for (k, v) in attrs.iter_mut() {
                if k.eq_ignore_ascii_case("style") {
                    *v = rewrite_css_asset_urls(v, url_map);
                } else {
                    replace_in_str(v);
                }
            }
            if tag.eq_ignore_ascii_case("style") {
                for c in children.iter_mut() {
                    if let DomNode::Text { text, .. } = c {
                        *text = rewrite_css_asset_urls(text, url_map);
                    }
                }
            }
            for c in children {
                remap_node_urls(c, url_map, replace_in_str);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                remap_node_urls(c, url_map, replace_in_str);
            }
        }
        DomNode::Frame { frame, .. } => {
            for s in &mut frame.sheets {
                s.css = rewrite_css_asset_urls(&s.css, url_map);
            }
            if let Some(f) = frame.fonts.as_mut() {
                *f = rewrite_css_asset_urls(f, url_map);
            }
            remap_node_urls(&mut frame.tree, url_map, replace_in_str);
        }
        _ => {}
    }
}

fn map_all_css(doc: &mut DcastDocument, f: impl Fn(&str) -> (String, usize)) -> usize {
    let mut total = 0usize;
    for ev in &mut doc.events {
        match &mut ev.payload {
            EventPayload::Kf(kf) => {
                for s in &mut kf.frame.sheets {
                    let (new_css, n) = f(&s.css);
                    s.css = new_css;
                    total += n;
                }
                total += map_node_css(&mut kf.frame.tree, &f);
            }
            EventPayload::Mut(m) => {
                for add in &mut m.add {
                    total += map_node_css(&mut add.n, &f);
                }
            }
            EventPayload::Css(c) => {
                if let Some(css) = c.css.as_mut() {
                    let (new_css, n) = f(css);
                    *css = new_css;
                    total += n;
                }
                if let Some(rule) = c.rule.as_mut() {
                    let (new_rule, n) = f(rule);
                    *rule = new_rule;
                    total += n;
                }
            }
            _ => {}
        }
    }
    total
}

fn map_node_css(node: &mut DomNode, f: &impl Fn(&str) -> (String, usize)) -> usize {
    let mut total = 0usize;
    match node {
        DomNode::Element { tag, children, .. } => {
            if tag.eq_ignore_ascii_case("style") {
                for c in children.iter_mut() {
                    if let DomNode::Text { text, .. } = c {
                        let (new_css, n) = f(text);
                        *text = new_css;
                        total += n;
                    }
                }
            }
            for c in children {
                total += map_node_css(c, f);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                total += map_node_css(c, f);
            }
        }
        DomNode::Frame { frame, .. } => {
            for s in &mut frame.sheets {
                let (new_css, n) = f(&s.css);
                s.css = new_css;
                total += n;
            }
            total += map_node_css(&mut frame.tree, f);
        }
        _ => {}
    }
    total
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
