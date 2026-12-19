use domcast_format::{DcastDocument, DomNode, EventPayload};
use std::collections::{BTreeMap, BTreeSet};
use subsetter::GlyphRemapper;
use ttf_parser::Face;

/// Collects every Unicode codepoint rendered across DOM text nodes, inputs, and mutations.
pub fn collect_used_codepoints(doc: &DcastDocument) -> BTreeSet<char> {
    let mut chars = BTreeSet::new();
    // Always preserve space and password-mask bullet for safe fallback.
    chars.insert(' ');
    chars.insert('\u{00A0}');
    chars.insert('\u{2022}');

    for ev in &doc.events {
        match &ev.payload {
            EventPayload::Kf(kf) => {
                collect_node_chars(&kf.frame.tree, &mut chars);
                for inp in &kf.frame.inputs {
                    if let Some(v) = &inp.val {
                        chars.extend(v.chars());
                    }
                }
            }
            EventPayload::Mut(m) => {
                for add in &m.add {
                    collect_node_chars(&add.n, &mut chars);
                }
                for (_id, txt) in &m.txt {
                    chars.extend(txt.chars());
                }
                for (_id, name, val) in &m.attr {
                    if matches!(
                        name.to_ascii_lowercase().as_str(),
                        "value" | "placeholder" | "title" | "aria-label"
                    ) && let Some(v) = val
                    {
                        chars.extend(v.chars());
                    }
                }
            }
            EventPayload::Inp(inp) => {
                if let Some(v) = &inp.val {
                    chars.extend(v.chars());
                }
            }
            _ => {}
        }
    }

    chars
}

fn collect_node_chars(node: &DomNode, out: &mut BTreeSet<char>) {
    match node {
        DomNode::Text { text, .. } => out.extend(text.chars()),
        DomNode::Element {
            tag,
            attrs,
            children,
            ..
        } => {
            if matches!(
                tag.to_ascii_lowercase().as_str(),
                "style" | "script" | "head"
            ) {
                return;
            }
            for k in ["value", "placeholder", "title", "aria-label"] {
                if let Some(v) = attrs.get(k) {
                    out.extend(v.chars());
                }
            }
            for c in children {
                collect_node_chars(c, out);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                collect_node_chars(c, out);
            }
        }
        DomNode::Frame { frame, .. } => {
            collect_node_chars(&frame.tree, out);
            for inp in &frame.inputs {
                if let Some(v) = &inp.val {
                    out.extend(v.chars());
                }
            }
        }
        _ => {}
    }
}

/// Returns true if `mime` or magic bytes look like a web/desktop font asset.
pub fn is_font_asset(bytes: &[u8], mime: &str) -> bool {
    let lower = mime.to_ascii_lowercase();
    if lower.contains("font") {
        return true;
    }
    if bytes.len() >= 4 {
        let sig = &bytes[..4];
        return sig == b"wOF2"
            || sig == b"wOFF"
            || sig == b"OTTO"
            || sig == b"true"
            || sig == [0x00, 0x01, 0x00, 0x00];
    }
    false
}

/// The layout features a subset can be drawn with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Features {
    /// Every one the font has.
    All,
    /// Those a browser applies to text whose CSS asks for none (`font-feature-settings`,
    /// `font-variant`), and `tnum`, which its own stylesheet asks for in list markers.
    Unasked,
}

/// [`subset_font_for`] text with any layout feature.
pub fn subset_font(bytes: &[u8], mime: &str, chars: &BTreeSet<char>) -> Option<(Vec<u8>, String)> {
    subset_font_for(bytes, mime, chars, Features::All)
}

/// Subsets a TTF, OTF, WOFF1, or WOFF2 font to the exact Unicode codepoints in `chars`, drawn with
/// `features`.
///
/// Rebuilds a valid OpenType `cmap` table (format 4 + optional format 12) and preserves
/// `hhea` (with its new `numberOfHMetrics`) and `OS/2` tables so browsers can load the
/// subsetted font directly. Returns `None` on any error or if the subset is not smaller,
/// guaranteeing callers can safely keep original bytes.
pub fn subset_font_for(bytes: &[u8], mime: &str, chars: &BTreeSet<char>, features: Features) -> Option<(Vec<u8>, String)> {
    if bytes.len() < 12 || chars.is_empty() {
        return None;
    }
    let _ = mime;

    // Decompress WOFF2/WOFF1 to raw SFNT if needed.
    let sfnt: Vec<u8> = match &bytes[..4] {
        b"wOF2" => wuff::decompress_woff2(bytes).ok()?,
        b"wOFF" => wuff::decompress_woff1(bytes).ok()?,
        [0x00, 0x01, 0x00, 0x00] | b"true" | b"OTTO" => bytes.to_vec(),
        _ => return None,
    };

    // (A live subset is drawn only until the whole font is there.)
    let hinted = features == Features::All && !sfnt.starts_with(b"OTTO");
    let kept = if hinted { with_hinting_letters(chars) } else { chars.clone() };
    let result = std::panic::catch_unwind(|| subset_sfnt(&sfnt, &kept, features)).ok()??;

    // Only keep subset if strictly smaller than the original asset.
    if result.0.len() >= bytes.len() {
        return None;
    }
    // Sanity-check the generated SFNT parses cleanly and retains glyph mappings.
    let check_face = Face::parse(&result.0, 0).ok()?;
    let mapped_count = chars
        .iter()
        .filter(|&&c| check_face.glyph_index(c).is_some())
        .count();
    if mapped_count == 0 {
        return None;
    }

    Some(result)
}

/// `chars` and, for each script they use, the letters FreeType's auto-hinter measures a TrueType
/// font by (its `afblue.dat`: the tops and bottoms of capitals, small letters and descenders).
/// Browsers on Linux hint text with it, and a subset without them draws the others differently.
fn with_hinting_letters(chars: &BTreeSet<char>) -> BTreeSet<char> {
    const SCRIPTS: [(std::ops::RangeInclusive<char>, &str); 3] = [
        ('A'..='\u{24f}', "THEZOCQSLUfijkdbhuvxzoescnrpqgy"),
        ('\u{370}'..='\u{3ff}', "ΓΒΕΖΘΟΩΔΞβθδζλξαειοπστωγημρφχψ"),
        ('\u{400}'..='\u{52f}', "БВЕПЗОСЭШхпншезосруф"),
    ];
    let mut out = chars.clone();
    for (script, letters) in SCRIPTS {
        if chars.range(script).any(|c| c.is_alphabetic()) {
            out.extend(letters.chars());
        }
    }
    out
}

/// A font with layout, variation or other tables: HarfBuzz's subsetter (the `harfbuzz`
/// feature) keeps its rendering; without it the font is kept whole.
#[cfg(feature = "harfbuzz")]
fn layout_subset(sfnt: &[u8], chars: &BTreeSet<char>, features: Features) -> Option<(Vec<u8>, String)> {
    let out = crate::hb::subset(sfnt, chars, features)?;
    let mime = if out.get(..4) == Some(b"OTTO") { "font/otf" } else { "font/ttf" };
    Some((out, mime.to_string()))
}

#[cfg(not(feature = "harfbuzz"))]
fn layout_subset(_sfnt: &[u8], _chars: &BTreeSet<char>, _features: Features) -> Option<(Vec<u8>, String)> {
    None
}

/// Tables the subsetter carries over (or `subset_sfnt` rebuilds), plus `DSIG`, which no
/// renderer reads. A font with any other table (layout: GSUB/GPOS/kern; variations:
/// fvar/gvar/CFF2/...; color; vertical metrics) would render differently after subsetting, so
/// it is kept whole: replay must stay identical.
const SUBSET_KEEPS: [&[u8; 4]; 16] = [
    b"glyf", b"loca", b"cvt ", b"fpgm", b"prep", b"CFF ", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"post",
    b"cmap", b"OS/2", b"gasp", b"DSIG",
];

fn subset_keeps_rendering(sfnt: &[u8]) -> bool {
    ttf_parser::RawFace::parse(sfnt, 0)
        .is_ok_and(|f| f.table_records.into_iter().all(|r| SUBSET_KEEPS.iter().any(|t| r.tag.to_bytes() == **t)))
}

fn subset_sfnt(sfnt: &[u8], chars: &BTreeSet<char>, features: Features) -> Option<(Vec<u8>, String)> {
    if !subset_keeps_rendering(sfnt) {
        return layout_subset(sfnt, chars, features);
    }
    let face = Face::parse(sfnt, 0).ok()?;
    let mut remapper = GlyphRemapper::new();
    // Always include glyph 0 (.notdef).
    remapper.remap(0);

    let mut codepoint_to_old_gid: Vec<(u32, u16)> = Vec::new();
    for &c in chars {
        if let Some(gid) = face.glyph_index(c) {
            remapper.remap(gid.0);
            codepoint_to_old_gid.push((c as u32, gid.0));
        }
    }

    if codepoint_to_old_gid.is_empty() {
        return None;
    }

    // Run native Rust subsetter.
    let sub_bytes = subsetter::subset(sfnt, 0, &remapper).ok()?;

    // Build Unicode codepoint -> new remapped glyph ID map.
    let mut cp_to_new: Vec<(u32, u16)> = codepoint_to_old_gid
        .into_iter()
        .filter_map(|(cp, old_gid)| remapper.get(old_gid).map(|new_gid| (cp, new_gid)))
        .collect();
    cp_to_new.sort_by_key(|&(cp, _)| cp);
    cp_to_new.dedup_by_key(|entry| entry.0);

    if cp_to_new.is_empty() {
        return None;
    }

    // Parse tables emitted by subsetter, inject rebuilt `cmap`, and preserve `OS/2` and `gasp`.
    // Its `hhea` stays: it counts the entries of the `hmtx` it wrote (fewer than the glyphs when
    // the last ones have one advance, as in a monospace font).
    let orig_tables = read_sfnt_tables(sfnt)?;
    let mut tables = read_sfnt_tables(&sub_bytes)?;

    let cmap_data = build_cmap_table(&cp_to_new);
    tables.insert(*b"cmap", cmap_data);

    for tag in [b"OS/2", b"gasp"] {
        if let Some(t) = orig_tables.get(tag) {
            tables.insert(*tag, t.clone());
        }
    }

    let sfnt_version = u32::from_be_bytes([sub_bytes[0], sub_bytes[1], sub_bytes[2], sub_bytes[3]]);
    let mime = if sfnt_version == u32::from_be_bytes(*b"OTTO") {
        "font/otf".to_string()
    } else {
        "font/ttf".to_string()
    };

    let rebuilt = write_sfnt(sfnt_version, tables)?;
    Some((rebuilt, mime))
}

fn read_sfnt_tables(data: &[u8]) -> Option<BTreeMap<[u8; 4], Vec<u8>>> {
    if data.len() < 12 {
        return None;
    }
    let num_tables = u16::from_be_bytes([data[4], data[5]]) as usize;
    let dir_end = 12usize.checked_add(num_tables.checked_mul(16)?)?;
    if data.len() < dir_end {
        return None;
    }
    let mut tables = BTreeMap::new();
    for i in 0..num_tables {
        let base = 12 + i * 16;
        let tag = [data[base], data[base + 1], data[base + 2], data[base + 3]];
        let offset = u32::from_be_bytes([
            data[base + 8],
            data[base + 9],
            data[base + 10],
            data[base + 11],
        ]) as usize;
        let length = u32::from_be_bytes([
            data[base + 12],
            data[base + 13],
            data[base + 14],
            data[base + 15],
        ]) as usize;
        let end = offset.checked_add(length)?;
        if end > data.len() {
            return None;
        }
        tables.insert(tag, data[offset..end].to_vec());
    }
    Some(tables)
}

fn write_sfnt(sfnt_version: u32, mut tables: BTreeMap<[u8; 4], Vec<u8>>) -> Option<Vec<u8>> {
    // Zero head.checkSumAdjustment before computing checksums.
    if let Some(head) = tables.get_mut(b"head")
        && head.len() >= 12
    {
        head[8..12].copy_from_slice(&0u32.to_be_bytes());
    }

    let num_tables = u16::try_from(tables.len()).ok()?;
    let max_pow2 = 1u16 << (15 - num_tables.leading_zeros().min(15));
    let search_range = max_pow2 * 16;
    let entry_selector = max_pow2.trailing_zeros() as u16;
    let range_shift = num_tables * 16 - search_range;

    let mut out = Vec::new();
    out.extend_from_slice(&sfnt_version.to_be_bytes());
    out.extend_from_slice(&num_tables.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    let dir_size = 12 + tables.len() * 16;
    let mut cur_offset = dir_size;
    let mut records = Vec::with_capacity(tables.len());
    let mut head_file_offset = None;

    for (tag, data) in &tables {
        let checksum = sfnt_checksum(data);
        if tag == b"head" {
            head_file_offset = Some(cur_offset);
        }
        records.push((*tag, checksum, cur_offset as u32, data.len() as u32));
        let padded_len = (data.len() + 3) & !3;
        cur_offset += padded_len;
    }

    for (tag, checksum, offset, length) in records {
        out.extend_from_slice(&tag);
        out.extend_from_slice(&checksum.to_be_bytes());
        out.extend_from_slice(&offset.to_be_bytes());
        out.extend_from_slice(&length.to_be_bytes());
    }

    for data in tables.values() {
        out.extend_from_slice(data);
        let pad = (4 - (data.len() % 4)) % 4;
        out.resize(out.len() + pad, 0);
    }

    // Fill head.checkSumAdjustment = 0xB1B0AFBA - whole_font_checksum.
    if let Some(head_off) = head_file_offset
        && head_off + 12 <= out.len()
    {
        let whole_checksum = sfnt_checksum(&out);
        let adj = 0xB1B0AFBAu32.wrapping_sub(whole_checksum);
        out[head_off + 8..head_off + 12].copy_from_slice(&adj.to_be_bytes());
    }

    Some(out)
}

fn sfnt_checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    let (chunks, rem) = data.as_chunks::<4>();
    for c in chunks {
        sum = sum.wrapping_add(u32::from_be_bytes(*c));
    }
    if !rem.is_empty() {
        let mut buf = [0u8; 4];
        buf[..rem.len()].copy_from_slice(rem);
        sum = sum.wrapping_add(u32::from_be_bytes(buf));
    }
    sum
}

/// Builds an OpenType `cmap` table with format 4 (BMP) and optional format 12 (full Unicode).
fn build_cmap_table(sorted_pairs: &[(u32, u16)]) -> Vec<u8> {
    let bmp: Vec<(u16, u16)> = sorted_pairs
        .iter()
        .filter(|&&(cp, _)| cp < 0xFFFF)
        .map(|&(cp, gid)| (cp as u16, gid))
        .collect();
    let has_non_bmp = sorted_pairs.iter().any(|&(cp, _)| cp > 0xFFFF);

    let fmt4 = build_cmap_format4(&bmp);
    let fmt12 = if has_non_bmp {
        Some(build_cmap_format12(sorted_pairs))
    } else {
        None
    };

    // Encoding records: (platformID 0, encodingID 3) -> format 4, (platformID 3, encodingID 1) -> format 4,
    // and optional (platformID 3, encodingID 10) -> format 12.
    let num_tables: u16 = if fmt12.is_some() { 3 } else { 2 };
    let header_len = 4 + (num_tables as usize) * 8;
    let fmt4_off = header_len as u32;
    let fmt12_off = fmt4_off + fmt4.len() as u32;

    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_be_bytes()); // version
    out.extend_from_slice(&num_tables.to_be_bytes());

    // Unicode BMP (0, 3)
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&3u16.to_be_bytes());
    out.extend_from_slice(&fmt4_off.to_be_bytes());

    // Windows Unicode BMP (3, 1)
    out.extend_from_slice(&3u16.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&fmt4_off.to_be_bytes());

    if fmt12.is_some() {
        // Windows Unicode full repertoire (3, 10)
        out.extend_from_slice(&3u16.to_be_bytes());
        out.extend_from_slice(&10u16.to_be_bytes());
        out.extend_from_slice(&fmt12_off.to_be_bytes());
    }

    out.extend_from_slice(&fmt4);
    if let Some(f12) = fmt12 {
        out.extend_from_slice(&f12);
    }
    out
}

fn build_cmap_format4(bmp_pairs: &[(u16, u16)]) -> Vec<u8> {
    // Group contiguous codepoints with matching delta (gid - cp) into segments.
    let mut segments: Vec<(u16, u16, i32)> = Vec::new();
    for &(cp, gid) in bmp_pairs {
        let delta = gid as i32 - cp as i32;
        if let Some(last) = segments.last_mut()
            && cp == last.1 + 1
            && delta == last.2
        {
            last.1 = cp;
        } else {
            segments.push((cp, cp, delta));
        }
    }
    // Mandatory sentinel segment.
    segments.push((0xFFFF, 0xFFFF, 1));

    let seg_count = segments.len() as u16;
    let seg_count_x2 = seg_count * 2;
    let max_pow2 = 1u16 << (15 - seg_count.leading_zeros().min(15));
    let search_range = max_pow2 * 2;
    let entry_selector = max_pow2.trailing_zeros() as u16;
    let range_shift = seg_count_x2 - search_range;

    let length = (16 + segments.len() * 8) as u16;
    let mut out = Vec::with_capacity(length as usize);
    out.extend_from_slice(&4u16.to_be_bytes()); // format
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes()); // language
    out.extend_from_slice(&seg_count_x2.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    for &(_, end_c, _) in &segments {
        out.extend_from_slice(&end_c.to_be_bytes());
    }
    out.extend_from_slice(&0u16.to_be_bytes()); // reservedPad
    for &(start_c, _, _) in &segments {
        out.extend_from_slice(&start_c.to_be_bytes());
    }
    for &(_, _, delta) in &segments {
        out.extend_from_slice(&(delta as i16).to_be_bytes());
    }
    for _ in &segments {
        out.extend_from_slice(&0u16.to_be_bytes()); // idRangeOffset = 0 (use idDelta)
    }
    out
}

fn build_cmap_format12(sorted_pairs: &[(u32, u16)]) -> Vec<u8> {
    let mut groups: Vec<(u32, u32, u32)> = Vec::new();
    for &(cp, gid) in sorted_pairs {
        let g = gid as u32;
        if let Some(last) = groups.last_mut()
            && cp == last.1 + 1
            && g == last.2 + (cp - last.0)
        {
            last.1 = cp;
        } else {
            groups.push((cp, cp, g));
        }
    }

    let length = (16 + groups.len() * 12) as u32;
    let mut out = Vec::with_capacity(length as usize);
    out.extend_from_slice(&12u16.to_be_bytes()); // format
    out.extend_from_slice(&0u16.to_be_bytes()); // reserved
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes()); // language
    out.extend_from_slice(&(groups.len() as u32).to_be_bytes());
    for (start_c, end_c, start_g) in groups {
        out.extend_from_slice(&start_c.to_be_bytes());
        out.extend_from_slice(&end_c.to_be_bytes());
        out.extend_from_slice(&start_g.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hinting_letters_come_with_their_script_only() {
        let of = |s: &str| with_hinting_letters(&s.chars().collect());
        assert_eq!(of("12 \u{a0}\u{2022}"), "12 \u{a0}\u{2022}".chars().collect());
        assert!("aHOxp".chars().all(|c| of("a").contains(&c)) && !of("a").contains(&'\u{43e}'));
        assert!(of("\u{436}").contains(&'\u{43e}') && !of("\u{436}").contains(&'o'));
    }

    /// A monospace font without layout tables: its subset's `hmtx` has as many entries as `hhea`
    /// says (browsers reject the font otherwise, and the text falls back to another face), and
    /// every character keeps its advance.
    #[test]
    fn a_monospace_subset_has_consistent_metrics() {
        let Some(font) = ["/System/Library/Fonts/Supplemental/Andale Mono.ttf", "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf"].iter().find_map(|p| std::fs::read(p).ok()) else {
            return; // a host without fonts
        };
        let mut tables = read_sfnt_tables(&font).unwrap();
        tables.retain(|t, _| SUBSET_KEEPS.contains(&t));
        let font = write_sfnt(0x0001_0000, tables).unwrap();
        let chars: BTreeSet<char> = "Office affix 0123 (a-b)".chars().collect();
        let (sub, _) = subset_font(&font, "font/ttf", &chars).expect("a subset");
        let t = read_sfnt_tables(&sub).unwrap();
        let u16_at = |tag: &[u8; 4], o: usize| usize::from(u16::from_be_bytes(t[tag][o..o + 2].try_into().unwrap()));
        let (glyphs, long) = (u16_at(b"maxp", 4), u16_at(b"hhea", 34));
        assert_eq!(t[b"hmtx"].len(), 4 * long + 2 * (glyphs - long), "{glyphs} glyphs, {long} long entries");
        let (a, b) = (Face::parse(&font, 0).unwrap(), Face::parse(&sub, 0).unwrap());
        for c in chars {
            let advance = |f: &Face| f.glyph_hor_advance(f.glyph_index(c).unwrap());
            assert_eq!(advance(&b), advance(&a), "{c}");
        }
    }
}
