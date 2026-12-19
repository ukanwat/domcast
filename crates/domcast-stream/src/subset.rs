//! Subsets of the page's platform fonts for live viewers (SCHEMA.md §3.3 packs whole files, 300 KB
//! to 2 MB each). The state always references the whole file; a viewer without it first gets a
//! subset in its place, which draws the same: every glyph the text can need, with the font's
//! layout tables, metrics and glyph ids (`domcast_opt::subset_font`). One subset per face, of
//! everything shown so far; when a frame brings a character it lacks, a larger one replaces it
//! ahead of that frame (`Hub`).

use domcast_format::{DcastEvent, EventPayload};
use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed, properties::{CanonicalDecompositionBorrowed, Decomposed}};
use std::collections::{BTreeSet, HashMap};
use regex::Regex;
use std::ops::RangeInclusive;
use std::sync::LazyLock;

/// Always in: what browsers draw of their own accord or a user is likely to type next. ASCII,
/// Latin-1, dashes, quotes, ellipsis, euro, trade mark, arrows, minus, shapes (list markers,
/// password bullets, disclosure triangles, emphasis marks), check marks, the `ic` unit's
/// character. (Wider sets double a subset: Liberation Sans is 32 KB gzip with this, 45 KB with all
/// Latin, punctuation and symbols, 207 KB whole.)
const BASE: [RangeInclusive<u32>; 14] = [
    0x20..=0x7E, 0xA0..=0xFF, 0x2010..=0x2027, 0x2030..=0x203A, 0x20AC..=0x20AC, 0x2122..=0x2122, 0x2190..=0x2193,
    0x2212..=0x2212, 0x25A0..=0x25FF, 0x2713..=0x2717, 0x300C..=0x300F, 0x6C34..=0x6C34, 0xFE45..=0xFE46, 0xFFFD..=0xFFFD,
];

/// CSS that makes the browser write characters found nowhere in the page: counter styles, and
/// `text-transform` / vertical text mapping to other forms.
const GENERATED: [(&str, RangeInclusive<u32>); 36] = [
    ("greek", 0x370..=0x3FF), ("arabic-indic", 0x660..=0x669), ("persian", 0x6F0..=0x6F9), ("urdu", 0x6F0..=0x6F9),
    ("armenian", 0x530..=0x58F), ("bengali", 0x980..=0x9FF), ("cambodian", 0x1780..=0x17FF), ("khmer", 0x1780..=0x17FF),
    ("devanagari", 0x900..=0x97F), ("ethiopic", 0x1200..=0x139F), ("georgian", 0x10A0..=0x10FF), ("gujarati", 0xA80..=0xAFF),
    ("gurmukhi", 0xA00..=0xA7F), ("hebrew", 0x590..=0x5FF), ("hiragana", 0x3040..=0x309F), ("katakana", 0x30A0..=0x30FF),
    ("kannada", 0xC80..=0xCFF), ("lao", 0xE80..=0xEFF), ("malayalam", 0xD00..=0xD7F), ("mongolian", 0x1800..=0x18AF),
    ("myanmar", 0x1000..=0x109F), ("oriya", 0xB00..=0xB7F), ("tamil", 0xB80..=0xBFF), ("telugu", 0xC00..=0xC7F),
    ("thai", 0xE00..=0xE7F), ("tibetan", 0xF00..=0xFFF), ("full-width", 0x3000..=0xFFEF), ("full-size-kana", 0x3040..=0x30FF),
    ("math-auto", 0x1D400..=0x1D7FF), ("vertical-", 0xFE10..=0xFE4F), ("cjk-", 0x3000..=0x9FFF), ("japanese-", 0x3000..=0x9FFF),
    ("korean-", 0x3000..=0xD7AF), ("chinese-", 0x3000..=0x9FFF), ("-ideograph", 0x3000..=0x9FFF), ("-earthly", 0x3000..=0x9FFF),
];
static GENERATED_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("(?i)(?:{})", GENERATED.map(|(w, _)| w).join("|"))).expect("words"));

/// Right-to-left text: the shaper swaps brackets and signs for their mirror images, and uses the
/// presentation forms of fonts without layout tables.
const RTL: [RangeInclusive<u32>; 5] = [0x590..=0x8FF, 0xFB1D..=0xFDFF, 0xFE70..=0xFEFF, 0x10800..=0x10FFF, 0x1E800..=0x1EFFF];
const RTL_FORMS: [RangeInclusive<u32>; 4] = [0x2200..=0x23FF, 0x2768..=0x2BFF, 0x3008..=0x301B, 0xFB1D..=0xFEFF];

/// A face's subset as sent: `version` grows when characters are added.
pub struct Subset {
    pub hash: String,
    pub version: u32,
    pub mime: String,
    pub bytes: Vec<u8>,
}

struct Face {
    /// The characters shown so far that the font has a glyph for: what its subset holds.
    has: BTreeSet<char>,
    /// How many characters had been shown when that was decided (they are only ever added).
    of: usize,
    version: u32,
}

#[derive(Default)]
pub struct Subsets {
    /// Uncompressed font files captured, by hash.
    files: HashMap<String, (String, Vec<u8>)>,
    faces: HashMap<String, Face>,
    chars: BTreeSet<char>,
}

impl Subsets {
    pub fn font(&mut self, hash: &str, mime: &str, bytes: &[u8]) {
        if matches!(mime, "font/ttf" | "font/otf") {
            self.files.entry(hash.to_string()).or_insert_with(|| (mime.to_string(), bytes.to_vec()));
        }
    }

    /// Characters a stylesheet's text brings.
    pub fn css(&mut self, text: &str) {
        self.text(text);
        for m in GENERATED_RE.find_iter(text) {
            let word = m.as_str().to_ascii_lowercase();
            for (_, range) in GENERATED.iter().filter(|(w, _)| *w == word) {
                self.chars.extend(range.clone().filter_map(char::from_u32));
            }
        }
    }

    /// Characters a piece of the page's text can be drawn with.
    fn text(&mut self, text: &str) {
        if self.chars.is_empty() {
            self.chars.extend(BASE.into_iter().flatten().filter_map(char::from_u32));
        }
        let mut new: BTreeSet<char> = escapes(text).collect();
        if !text.is_ascii() {
            new.extend(text.chars().filter(|c| !c.is_ascii()));
        }
        new.retain(|c| !self.chars.contains(c));
        // Marks compose with ASCII letters too: a text with a new character is taken whole.
        // The shaper composes and decomposes as the font allows, step by step.
        if new.iter().any(|c| *c >= '\u{300}') {
            new.extend(ComposingNormalizerBorrowed::new_nfc().normalize(text).chars().filter(|c| !c.is_ascii()));
            new.extend(DecomposingNormalizerBorrowed::new_nfd().normalize(text).chars().filter(|c| !c.is_ascii()));
        }
        let mut todo: Vec<char> = new.into_iter().filter(|c| !self.chars.contains(c)).collect();
        while let Some(c) = todo.pop() {
            if !self.chars.insert(c) {
                continue;
            }
            // `text-transform`, small caps.
            todo.extend(c.to_uppercase().chain(c.to_lowercase()));
            match CanonicalDecompositionBorrowed::new().decompose(c) {
                Decomposed::Default => {}
                Decomposed::Singleton(a) => todo.push(a),
                Decomposed::Expansion(a, b) => todo.extend([a, b]),
            }
            let within = |r: &[RangeInclusive<u32>]| r.iter().any(|r| r.contains(&(c as u32)));
            if within(&RTL) {
                todo.extend(RTL_FORMS.into_iter().flatten().filter_map(char::from_u32).filter(|c| !self.chars.contains(c)));
            }
            // Thai marks in the private use area, in fonts without layout tables.
            if ('\u{e00}'..='\u{e7f}').contains(&c) {
                todo.extend(('\u{f700}'..='\u{f8ff}').filter(|c| !self.chars.contains(c)));
            }
        }
    }

    /// The characters of `events` (as sent: `json`), and the subsets they make new or larger.
    pub fn events(&mut self, events: &[DcastEvent], json: impl FnOnce() -> String) -> Vec<Subset> {
        let mut used = BTreeSet::new();
        let mut text = false;
        for ev in events {
            let fonts = match &ev.payload {
                EventPayload::Kf(k) => k.frame.fonts.as_deref(),
                EventPayload::Mut(m) => m.fonts.as_deref(),
                EventPayload::Inp(_) | EventPayload::Css(_) => None,
                _ => continue,
            };
            text = true;
            if let Some(css) = fonts {
                used.extend(crate::frame::referenced_assets(css, &[]));
            }
        }
        if !text {
            return Vec::new();
        }
        self.css(&json());
        for h in used {
            if self.files.contains_key(&h) {
                self.faces.entry(h).or_insert(Face { has: BTreeSet::new(), of: 0, version: 0 });
            }
        }
        let mut out = Vec::new();
        for (hash, face) in self.faces.iter_mut().filter(|(_, f)| f.of != self.chars.len()) {
            face.of = self.chars.len();
            let (mime, bytes) = &self.files[hash];
            let Ok(f) = ttf_parser::Face::parse(bytes, 0) else { continue };
            let has: BTreeSet<char> = self.chars.iter().copied().filter(|c| f.glyph_index(*c).is_some()).collect();
            if has.is_subset(&face.has) {
                continue;
            }
            let at = std::time::Instant::now();
            let sub = domcast_opt::subset_font(bytes, mime, &has);
            face.has = has;
            face.version += 1;
            let Some((sub, mime)) = sub else { continue };
            // Not worth a second download.
            if face.version == 1 && sub.len() * 10 > bytes.len() * 6 {
                continue;
            }
            crate::trace(serde_json::json!({ "ev": "subset", "hash": hash, "v": face.version, "chars": face.has.len(), "from": bytes.len(), "to": sub.len(), "ms": at.elapsed().as_millis() as u64 }));
            out.push(Subset { hash: hash.clone(), version: face.version, mime, bytes: sub });
        }
        out
    }
}

/// Characters written as CSS escapes (`\201C`), with however many backslashes the text's own
/// encoding (JSON) put before them.
fn escapes(text: &str) -> impl Iterator<Item = char> + '_ {
    text.split('\\').skip(1).filter_map(|s| {
        let n = s.bytes().take(6).take_while(u8::is_ascii_hexdigit).count();
        char::from_u32(u32::from_str_radix(&s[..n], 16).ok()?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(css: &[&str], text: &str) -> BTreeSet<char> {
        let mut s = Subsets::default();
        css.iter().for_each(|c| s.css(c));
        s.text(text);
        s.chars
    }

    /// The characters text is drawn with, not only those it is written with.
    #[test]
    fn characters_text_can_be_drawn_with() {
        let c = chars(&[], "plain");
        assert!("Aé\u{2026}\u{2022}\u{25b8}".chars().all(|x| c.contains(&x)) && !c.contains(&'\u{3a9}'));
        // Upper case; a base letter and its mark, composed one step at a time.
        assert!(chars(&[], "\u{3c9}").contains(&'\u{3a9}'));
        let c = chars(&[], "a\u{302}\u{301}");
        assert!("\u{e2}\u{1ea5}\u{302}\u{301}".chars().all(|x| c.contains(&x)));
        // Generated content written as an escape, plain and inside JSON; counters.
        assert!(chars(&["a::before{content:\"\\2603\"}"], "").contains(&'\u{2603}'));
        assert!(chars(&["{\"css\":\"a{content:'\\\\2603 x'}\"}"], "").contains(&'\u{2603}'));
        assert!(chars(&["ol{list-style:Hebrew}"], "").contains(&'\u{5d0}'));
        // Mirrored signs in right-to-left text.
        assert!(chars(&[], "\u{5d0} \u{2264}").contains(&'\u{2265}'));
    }
}
