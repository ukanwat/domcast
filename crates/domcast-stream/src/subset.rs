//! Subsets of the page's platform fonts for live viewers (SCHEMA.md §3.3 packs whole files, 300 KB
//! to 2 MB each). The state always references the whole file; a viewer without it first gets a
//! subset in its place, which draws the same: every glyph the text can need (with the layout
//! features its CSS asks for, if any), with the font's layout tables, metrics and glyph ids (`domcast_opt::subset_font`). One subset per face,
//! which grows: when the document needs a character it lacks, a larger one follows, and a frame
//! that needs it says so (`Hub::font_notices`).

use domcast_format::{DcastEvent, DomNode, EventPayload};
use domcast_opt::{Chars, Features, add_css};
use crate::hub::Asset;
use std::collections::{BTreeSet, HashMap};
use regex::Regex;
use std::sync::LazyLock;

/// A declaration that asks for layout features (its value is none of the words for "no others":
/// anything else, or not seen here, may be), or MathML, whose layout does. Without one, text is drawn
/// with the features browsers apply of their own accord. (Quotes and their escapes: inside JSON.)
static ASKS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:\bfont-(?:feature-settings|variant[a-z-]*)(?:[\s\\"]|/\*.*?\*/)*:[\s\\"]*(none|normal|inherit|initial|unset|revert)?)|(\bsmall-caps\b|"math")"#).expect("a pattern")
});

fn asks_features(text: &str) -> bool {
    ASKS.captures_iter(text).any(|c| c.get(1).is_none())
}

/// What the document shown needs of a face's subset, and its newest subset.
pub struct Subset {
    pub hash: String,
    /// A new version, encoded to be sent (each holds every character of the ones before it).
    pub new: Option<Asset>,
    /// By older version (from 1): the characters the document may draw that it lacks. Empty: it
    /// will do.
    pub lacks: Vec<String>,
}

#[derive(Default)]
struct Face {
    /// The characters the font has a glyph for.
    all: Chars,
    /// The characters each version holds, and the layout features.
    has: Vec<(Chars, Features)>,
    /// Kept whole: its subset is not worth a second download.
    whole: bool,
    /// The state of `Subsets::rev` it was last judged at.
    rev: u64,
}

#[derive(Default)]
pub struct Subsets {
    /// Uncompressed font files captured, by hash.
    files: HashMap<String, (String, Vec<u8>)>,
    faces: HashMap<String, Face>,
    /// Characters of the document shown, and of each stylesheet text (with the stylesheets it
    /// refers to), by hash.
    text: Chars,
    sheets: HashMap<String, (Chars, bool, Vec<String>)>,
    /// Whether that document's text may ask for layout features ([`ASKS`]); of `sheets`, theirs.
    asks: bool,
    /// The stylesheets that document uses.
    using: BTreeSet<String>,
    /// The fonts that document uses.
    used: BTreeSet<String>,
    epoch: Option<u32>,
    /// Counts changes of those.
    rev: u64,
}

impl Subsets {
    pub fn font(&mut self, hash: &str, mime: &str, bytes: &[u8]) {
        if matches!(mime, "font/ttf" | "font/otf") {
            self.files.entry(hash.to_string()).or_insert_with(|| (mime.to_string(), bytes.to_vec()));
        }
    }

    /// The text of stylesheet `hash`.
    pub fn css(&mut self, hash: &str, text: &str) {
        self.sheets.entry(hash.to_string()).or_insert_with(|| {
            let mut c = Chars::default();
            add_css(&mut c, text);
            (c, asks_features(text), crate::frame::referenced_assets(text, &[]).into_iter().collect())
        });
    }

    /// The characters of `events` (as sent: `json`), and the faces whose needs they change.
    pub fn events(&mut self, events: &[DcastEvent], json: impl FnOnce() -> String) -> Vec<Subset> {
        let mut text = false;
        for ev in events {
            let mut fonts: Vec<&str> = Vec::new();
            match &ev.payload {
                EventPayload::Kf(k) => {
                    if self.epoch != Some(k.epoch) {
                        self.epoch = Some(k.epoch);
                        self.text.clear();
                        self.asks = false;
                        self.used.clear();
                        self.using.clear();
                        self.rev += 1;
                    }
                    fonts.extend(k.frame.fonts.as_deref());
                    frame_fonts(&k.frame.tree, &mut fonts);
                }
                EventPayload::Mut(m) => {
                    fonts.extend(m.fonts.as_deref().into_iter().chain(m.frame_fonts.iter().map(|(_, f)| f.as_str())));
                    m.add.iter().for_each(|a| frame_fonts(&a.n, &mut fonts));
                }
                EventPayload::Inp(_) | EventPayload::Css(_) => {}
                _ => continue,
            }
            text = true;
            for css in fonts {
                self.used.extend(crate::frame::referenced_assets(css, &[]));
            }
        }
        if !text {
            return Vec::new();
        }
        let json = json();
        self.rev += u64::from(add_css(&mut self.text, &json));
        if !self.asks && asks_features(&json) {
            self.asks = true;
            self.rev += 1;
        }
        let mut refs: Vec<String> = crate::frame::referenced_assets(&json, &[]).into_iter().collect();
        while let Some(h) = refs.pop() {
            if let Some((_, _, more)) = self.sheets.get(&h)
                && self.using.insert(h)
            {
                self.rev += 1;
                refs.extend(more.iter().cloned());
            }
        }
        let need = self.using.iter().fold(self.text.clone(), |n, h| n.zip(&self.sheets[h].0, |a, b| a | b));
        let asks = self.asks || self.using.iter().any(|h| self.sheets[h].1);
        let features = if asks { Features::All } else { Features::Unasked };
        let (rev, files) = (self.rev, &self.files);
        // The faces of the document whose needs changed, and what each needs.
        let mut due = Vec::new();
        for h in self.used.iter().filter(|h| files.contains_key(*h)) {
            if !self.faces.contains_key(h) {
                self.faces.insert(h.clone(), Face { all: covered(&files[h].1), ..Default::default() });
            }
        }
        for (hash, face) in self.faces.iter_mut().filter(|(h, f)| !f.whole && f.rev != rev && self.used.contains(*h)) {
            face.rev = rev;
            let need = need.zip(&face.all, |a, b| a & b);
            due.push((hash, &files[hash], face, need));
        }
        // Subsetting and compressing take 5-20 ms a face: side by side.
        std::thread::scope(|s| {
            let running: Vec<_> = due.into_iter().map(|(hash, file, face, need)| s.spawn(move || face_needs(hash, file, face, &need, features))).collect();
            running.into_iter().filter_map(|t| t.join().ok().flatten()).collect()
        })
    }
}

/// The platform font rules of the frames in `n`.
fn frame_fonts<'a>(n: &'a DomNode, out: &mut Vec<&'a str>) {
    match n {
        DomNode::Element { children, .. } | DomNode::ShadowRoot { children, .. } => children.iter().for_each(|c| frame_fonts(c, out)),
        DomNode::Frame { frame, .. } => {
            out.extend(frame.fonts.as_deref());
            frame_fonts(&frame.tree, out);
        }
        _ => {}
    }
}

/// The characters a font has a glyph for.
fn covered(font: &[u8]) -> Chars {
    let mut all = Chars::default();
    if let Ok(f) = ttf_parser::Face::parse(font, 0) {
        for t in f.tables().cmap.iter().flat_map(|c| c.subtables).filter(|t| t.is_unicode()) {
            t.codepoints(|c| all.extend(char::from_u32(c).filter(|c| f.glyph_index(*c).is_some())));
        }
    }
    all
}

/// A face's state for a document that needs `need` of it, drawn with `features`: a new version if
/// its newest lacks some.
fn face_needs(hash: &str, (mime, bytes): &(String, Vec<u8>), face: &mut Face, need: &Chars, features: Features) -> Option<Subset> {
    // (Any character may be drawn by a feature the subset was made without.)
    let lacks = |(has, with): &(Chars, Features)| if features == Features::All && *with != features { need.clone() } else { need.zip(has, |n, h| n & !h) };
    let mut new = None;
    if face.has.last().is_none_or(|h| !lacks(h).is_empty()) {
        let at = std::time::Instant::now();
        let (has, features) = face.has.last().map_or_else(|| (need.clone(), features), |(h, f)| (h.zip(need, |a, b| a | b), if *f == Features::All { *f } else { features }));
        let sub = domcast_opt::subset_font_for(bytes, mime, &has.iter().collect(), features);
        let Some((sub, mime)) = sub.filter(|(s, _)| !face.has.is_empty() || s.len() * 10 <= bytes.len() * 6) else {
            face.whole = face.has.is_empty();
            return None;
        };
        face.has.push((has, features));
        let (from, to) = (bytes.len(), sub.len());
        let asset = Asset::subset(hash.to_string(), mime, sub, face.has.len() as u32);
        crate::trace(serde_json::json!({ "ev": "subset", "hash": hash, "v": face.has.len(), "from": from, "to": to, "ms": at.elapsed().as_millis() as u64 }));
        new = Some(asset);
    }
    let lacks = face.has[..face.has.len() - 1].iter().map(|h| lacks(h).iter().collect()).collect();
    Some(Subset { hash: hash.to_string(), new, lacks })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text that asks for layout features, in a stylesheet, an attribute or an inserted rule, and
    /// CSS that only turns them off or names them.
    #[test]
    fn what_asks_for_layout_features() {
        for t in ["a{font-variant-numeric:tabular-nums}", "a{FONT-FEATURE-SETTINGS : \"ss01\"}", "a{font:small-caps 1em x}", "a{font-variant: var(--x)}", r#"{"style":"font-feature-settings:\"tnum\""}"#,
            r#"["font-variant","all-small-caps"]{"font-variant":"small-caps"}"#, "a{font-variant/* x */:/* y */normal}", r#"[4,"math",{},[]]"#, "a{-webkit-font-feature-settings:'liga' 0}"] {
            assert!(asks_features(t), "{t}");
        }
        for t in ["a{font-variant:normal}", "a{font-feature-settings:normal;font-variant-ligatures:none}", "a{transition:font-variant-caps 1s}", "a{font-variation-settings:\"wght\" 400;font-weight:700}", "mathematics", r#"{"style":"font-variant-caps:\"normal\""}"#] {
            assert!(!asks_features(t), "{t}");
        }
    }

    /// A font with many layout features is subset to those browsers apply unasked, and larger (its
    /// older version lacking what is drawn) once the document asks for one; it never shrinks.
    #[test]
    fn a_subset_has_the_features_the_document_asks_for() {
        let Some(font) = ["/System/Library/Fonts/Supplemental/STIXTwoText.ttf", "/usr/share/fonts/opentype/inter/Inter-Regular.otf"].iter().find_map(|p| std::fs::read(p).ok()) else {
            return; // a host without such a font
        };
        let mut s = Subsets::default();
        s.font("00000000000000f1", "font/ttf", &font);
        s.css("00000000000000c1", "p{font-variant-numeric:oldstyle-nums}");
        let mut page = |epoch: u32, sheet: &str| {
            use crate::publish::tests::{el, frame};
            let mut f = frame(el(1, "html", &[], vec![]), vec![], vec![]);
            f.fonts = Some("url(dcast://a/00000000000000f1)".into());
            f.sheets.clear();
            let ev = DcastEvent::new(1, EventPayload::Kf(domcast_format::KfEvent { epoch, frame: f, extra: Default::default() }));
            s.events(&[ev], || format!("{sheet} Hello 0123")).pop().map(|s| (s.new.map(|a| a.bytes.len()), s.lacks))
        };
        let (small, _) = page(1, "").unwrap();
        let (large, lacks) = page(2, "dcast://a/00000000000000c1").unwrap();
        assert!(small.unwrap() * 10 < large.unwrap() * 9, "{small:?} {large:?}");
        assert!(lacks.len() == 1 && lacks[0].contains('H') && lacks[0].contains('0'), "{lacks:?}");
        let (none, lacks) = page(3, "").unwrap();
        assert!(none.is_none() && lacks == [""], "{lacks:?}");
    }

    /// Preparing a page costs little next to reading it: 1 MB of page and 20 fonts, some words of
    /// it generating CJK, once each font's subset is made.
    #[test]
    fn a_page_is_prepared_in_little_time() {
        let Some(font) = ["/System/Library/Fonts/Supplemental/Arial.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf"]
            .iter()
            .find_map(|p| std::fs::read(p).ok())
        else {
            return; // a host without fonts
        };
        let mut s = Subsets::default();
        s.css("00000000000000cc", "ol{list-style:cjk-decimal}ul{list-style:korean-hangul-formal}");
        let mut css = String::new();
        for i in 0..20 {
            s.font(&format!("{i:016x}"), "font/ttf", &font);
            css.push_str(&format!("url(dcast://a/{i:016x})"));
        }
        let mut page = |epoch: u32| {
            use crate::publish::tests::{el, frame};
            let mut f = frame(el(1, "html", &[], vec![]), vec![], vec![]);
            f.fonts = Some(css.clone());
            f.sheets.clear();
            let ev = DcastEvent::new(1, EventPayload::Kf(domcast_format::KfEvent { epoch, frame: f, extra: Default::default() }));
            let text = format!("dcast://a/00000000000000cc Page \u{416} caf\u{e9} {}", "lorem ipsum \u{201c}dolor\u{201d} ".repeat(40_000));
            let at = std::time::Instant::now();
            let n = s.events(&[ev], || text).len();
            (n, at.elapsed().as_millis())
        };
        let first = page(1);
        let next = page(2);
        println!("20 fonts: first page {} ms, next {} ms", first.1, next.1);
        assert_eq!((first.0, next.0), (20, 20));
        assert!(next.1 < if cfg!(debug_assertions) { 1000 } else { 60 }, "{} ms", next.1);
    }
}
