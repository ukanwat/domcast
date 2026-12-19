//! HarfBuzz's subsetter (vendored, `build.rs`): subsets fonts whose layout (GSUB/GPOS/kern/AAT),
//! variations (fvar/gvar/HVAR) or other tables the native subsetter can't carry, keeping their
//! rendering. Every layout feature (or those that can apply: [`Features`]), script, name and table stays; glyph ids stay as they are, so
//! tables HarfBuzz passes through unchanged stay valid; only glyphs no kept character reaches
//! (directly or through layout substitutions) lose their outlines and variation data.

use crate::Features;
use std::collections::BTreeSet;
use std::os::raw::{c_char, c_uint, c_void};

#[repr(C)]
struct Blob(c_void);
#[repr(C)]
struct Face(c_void);
#[repr(C)]
struct Input(c_void);
#[repr(C)]
struct Set(c_void);

const MEMORY_MODE_READONLY: c_uint = 1;
const SETS_GLYPH_INDEX: c_uint = 0;
const SETS_UNICODE: c_uint = 1;
const SETS_DROP_TABLE_TAG: c_uint = 3;
const SETS_NAME_ID: c_uint = 4;
const SETS_NAME_LANG_ID: c_uint = 5;
const SETS_LAYOUT_FEATURE_TAG: c_uint = 6;
const FLAGS: c_uint = 0x02 /* RETAIN_GIDS */
    | 0x08 /* NAME_LEGACY */
    | 0x20 /* PASSTHROUGH_UNRECOGNIZED */
    | 0x40 /* NOTDEF_OUTLINE */
    | 0x80 /* GLYPH_NAMES */
    | 0x100 /* NO_PRUNE_UNICODE_RANGES */;

unsafe extern "C" {
    fn hb_blob_create(data: *const c_char, length: c_uint, mode: c_uint, user_data: *mut c_void, destroy: Option<unsafe extern "C" fn(*mut c_void)>) -> *mut Blob;
    fn hb_blob_destroy(blob: *mut Blob);
    fn hb_blob_get_data(blob: *mut Blob, length: *mut c_uint) -> *const c_char;
    fn hb_face_create(blob: *mut Blob, index: c_uint) -> *mut Face;
    fn hb_face_destroy(face: *mut Face);
    fn hb_face_reference_blob(face: *mut Face) -> *mut Blob;
    fn hb_subset_input_create_or_fail() -> *mut Input;
    fn hb_subset_input_destroy(input: *mut Input);
    fn hb_subset_input_set(input: *mut Input, set_type: c_uint) -> *mut Set;
    fn hb_subset_input_set_flags(input: *mut Input, value: c_uint);
    fn hb_subset_or_fail(source: *mut Face, input: *const Input) -> *mut Face;
    fn hb_set_add(set: *mut Set, codepoint: u32);
    fn hb_set_clear(set: *mut Set);
    fn hb_set_invert(set: *mut Set);
}

/// `sfnt` subset to the glyphs `chars` reach through `features`; `None` if HarfBuzz fails or the glyphs its layout
/// can produce are not known (the font is then kept whole).
pub fn subset(sfnt: &[u8], chars: &BTreeSet<char>, features: Features) -> Option<Vec<u8>> {
    // HarfBuzz follows GSUB from the characters to every glyph they can become, but not Apple's
    // `morx` (macOS faces: ligatures, alternates): those glyphs are named here.
    let glyphs = crate::aat::substitutes(sfnt, chars)?;
    let sfnt = &*unicode_cmap(sfnt)?;
    let len = c_uint::try_from(sfnt.len()).ok()?;
    // SAFETY: every object is created and destroyed here; `sfnt` outlives the read-only blob
    // (the source face reads it, the subset is copied out before anything is destroyed).
    unsafe {
        let blob = hb_blob_create(sfnt.as_ptr().cast(), len, MEMORY_MODE_READONLY, std::ptr::null_mut(), None);
        let face = hb_face_create(blob, 0);
        let input = hb_subset_input_create_or_fail();
        let mut out = None;
        if !input.is_null() {
            let unicodes = hb_subset_input_set(input, SETS_UNICODE);
            for c in chars {
                hb_set_add(unicodes, *c as u32);
            }
            let gids = hb_subset_input_set(input, SETS_GLYPH_INDEX);
            for g in &glyphs {
                hb_set_add(gids, u32::from(*g));
            }
            // Keep every table (none dropped), layout feature, name and name language.
            hb_set_clear(hb_subset_input_set(input, SETS_DROP_TABLE_TAG));
            for all in [SETS_NAME_ID, SETS_NAME_LANG_ID] {
                let s = hb_subset_input_set(input, all);
                hb_set_clear(s);
                hb_set_invert(s);
            }
            // The set starts as what HarfBuzz, the browsers' shaper, turns on unasked (or a
            // browser for it: vertical text, spacing of CJK punctuation).
            let tags = hb_subset_input_set(input, SETS_LAYOUT_FEATURE_TAG);
            match features {
                Features::All => {
                    hb_set_clear(tags);
                    hb_set_invert(tags);
                }
                Features::Unasked => hb_set_add(tags, u32::from_be_bytes(*b"tnum")),
            }
            hb_subset_input_set_flags(input, FLAGS);
            let sub = hb_subset_or_fail(face, input);
            if !sub.is_null() {
                let b = hb_face_reference_blob(sub);
                let mut n: c_uint = 0;
                let data = hb_blob_get_data(b, &mut n);
                if !data.is_null() && n > 0 {
                    out = Some(std::slice::from_raw_parts(data.cast::<u8>(), n as usize).to_vec());
                }
                hb_blob_destroy(b);
                hb_face_destroy(sub);
            }
            hb_subset_input_destroy(input);
        }
        hb_face_destroy(face);
        hb_blob_destroy(blob);
        out
    }
}

/// HarfBuzz's subsetter reads Unicode character maps of encodings (0,3), (0,4), (3,1) and (3,10)
/// only, and writes a font without any for one that has just the older Unicode ids (0,0..2)
/// (macOS's Helvetica Neue Regular and Bold). Such a map is relabelled (0,3): the same map, by
/// its current name.
fn unicode_cmap(sfnt: &[u8]) -> Option<std::borrow::Cow<'_, [u8]>> {
    let u16_at = |o: usize| Some(u16::from_be_bytes(sfnt.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |o: usize| Some(u32::from_be_bytes(sfnt.get(o..o + 4)?.try_into().ok()?) as usize);
    let Some(rec) = (0..u16_at(4)? as usize).map(|i| 12 + 16 * i).find(|r| sfnt.get(*r..r + 4) == Some(b"cmap")) else {
        return Some(sfnt.into());
    };
    let cmap = u32_at(rec + 8)?;
    let mut old = None;
    for r in (0..u16_at(cmap + 2)? as usize).map(|i| cmap + 4 + 8 * i) {
        match (u16_at(r)?, u16_at(r + 2)?) {
            (0, 3 | 4) | (3, 1 | 10) => return Some(sfnt.into()),
            (0, 0..=2) => old = Some(r),
            _ => {}
        }
    }
    let Some(r) = old else { return Some(sfnt.into()) };
    let mut out = sfnt.to_vec();
    out[r + 2..r + 4].copy_from_slice(&3u16.to_be_bytes());
    Some(out.into())
}

#[cfg(test)]
mod tests {
    /// A host font with layout tables (GSUB/GPOS/kern) subsets: smaller, every kept character
    /// still maps to its glyph, and the glyph ids and advances are the original's.
    #[test]
    fn subsets_layout_fonts_keeping_glyphs() {
        let Some(path) = ["/System/Library/Fonts/Supplemental/Verdana.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"]
            .into_iter()
            .find(|p| std::path::Path::new(p).exists())
        else {
            return; // a host without fonts
        };
        let font = std::fs::read(path).unwrap();
        let chars: std::collections::BTreeSet<char> = "Hacker News: fi fl 0123".chars().collect();
        let out = super::subset(&font, &chars, super::Features::All).expect("subset");
        assert!(out.len() < font.len() / 2, "{} -> {}", font.len(), out.len());
        let (a, b) = (ttf_parser::Face::parse(&font, 0).unwrap(), ttf_parser::Face::parse(&out, 0).unwrap());
        for c in &chars {
            let g = a.glyph_index(*c).unwrap();
            assert_eq!(b.glyph_index(*c), Some(g), "{c}");
            assert_eq!(b.glyph_hor_advance(g), a.glyph_hor_advance(g), "{c}");
        }
        assert!(b.tables().gpos.is_some() == a.tables().gpos.is_some() && b.tables().gsub.is_some() == a.tables().gsub.is_some());
    }
}

