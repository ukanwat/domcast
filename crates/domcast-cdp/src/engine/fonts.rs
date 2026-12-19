//! Platform fonts (SCHEMA.md §3.3): which platform faces the engine rendered the page's text
//! with, and the `@font-face` rules that make a replay resolve the page's family names to them.
//!
//! The truth is the engine's: every state read's `DOMSnapshot` gives each text run's computed
//! `font-family` list, weight, style and stretch (its *request*); `CSS.getPlatformFontsForNode`
//! on one element per new request says which faces rendered it. The face that resolved the
//! request (not a per-character system fallback, e.g. an emoji face) is packed, read from the
//! host's font files ([`FontFiles`]), and the request's family name is mapped to it.

use super::transport::MaybeSend;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// One platform face as a font file, with the `@font-face` descriptors (`font-weight:...;
/// font-style:...;font-stretch:...`) under which CSS font matching picks it as the platform did.
pub struct PlatformFace {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub desc: String,
    /// A variable font: one file for every named instance, which its descriptors' ranges cover
    /// (a viewer's local copy by one instance's name would pin that instance).
    pub variable: bool,
}

/// The host's font files, by PostScript name. Only a host whose files are the browser's (it
/// launched the browser on its own machine) provides one.
pub trait FontFiles: MaybeSend {
    fn face(&mut self, postscript: &str) -> Option<PlatformFace>;
    /// Can [`face`](Self::face) answer without waiting (e.g. for an index being built)?
    fn ready(&mut self) -> bool {
        true
    }
}

/// Generic family keywords: `@font-face` cannot name them, so a replay writes them as
/// `"dc-<generic>"` (the player rewrites them in the page's CSS, SCHEMA.md §3.3).
pub const GENERICS: [&str; 7] = ["serif", "sans-serif", "monospace", "cursive", "fantasy", "system-ui", "math"];

/// A text run's font request: computed `font-family`, `font-weight`, `font-style`, `font-stretch`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Request {
    pub family: String,
    pub weight: String,
    pub style: String,
    pub stretch: String,
}

/// A request's resolution: the PostScript name of the platform face that resolved it, or none
/// (a web font rendered it, or only fallback faces did).
type Resolved = Option<String>;

#[derive(Default)]
pub struct FontState {
    pub files: Option<Box<dyn FontFiles>>,
    /// The document generation the requests below belong to.
    doc_gen: u64,
    /// Requests seen in this document: `None` while the engine is asked.
    requests: BTreeMap<Request, Option<Resolved>>,
    /// Packed faces, by PostScript name: their `src` and descriptors (`None`: no file for it).
    faces: HashMap<String, Option<(String, String)>>,
    /// The root element's computed `font-family` (the page's, or the browser's default font).
    root: Option<String>,
    /// The family names the page's own `@font-face` rules define (lowercase): web fonts, which
    /// travel as the page's CSS; a request maps the first family of its list that is not one.
    pub webfonts: BTreeSet<String>,
    /// The document's `@font-face` rules (`FrameSnapshot.fonts`).
    pub css: Option<String>,
    /// A request came back before the host's files were ready: a later read asks again.
    pub waiting: bool,
    /// Font snapshots (after a subtree read added elements): one in flight (started at that
    /// time), one more due once it is allowed (elements were added since).
    pub snap_started: Option<u64>,
    pub snap_due: bool,
    /// The next one may start then: snapshots take at most a tenth of the time (each is a
    /// whole-page read; on a large page it costs as much as a full read).
    pub snap_next: u64,
}

impl FontState {
    /// Requests were put back while the host's files were not ready, and now they are: the
    /// next full read asks again (once).
    pub fn take_ready_retry(&mut self) -> bool {
        let retry = self.waiting && self.files.as_mut().is_some_and(|f| f.ready());
        if retry {
            self.waiting = false;
        }
        retry
    }
}

impl FontState {
    /// From a state read's snapshot: requests not seen yet in this document, each with the
    /// page `backendNodeId` of an element holding a text run that makes it (the one with the
    /// most text). A new document starts over.
    pub fn on_snapshot(&mut self, r: &Value, doc_gen: u64) -> Vec<(Request, u64)> {
        if self.files.is_none() {
            return Vec::new();
        }
        if doc_gen != self.doc_gen {
            self.doc_gen = doc_gen;
            self.requests.clear();
            self.root = None;
            self.css = None;
        }
        let Some(doc) = r.pointer("/documents/0") else { return Vec::new() };
        let strings: Vec<&str> = r.get("strings").and_then(|s| s.as_array()).map(|a| a.iter().map(|s| s.as_str().unwrap_or("")).collect()).unwrap_or_default();
        let s = |v: Option<&Value>| v.and_then(|i| i.as_i64()).filter(|i| *i >= 0).and_then(|i| strings.get(i as usize)).copied().unwrap_or("");
        let arr = |p: &str| doc.pointer(p).and_then(|a| a.as_array()).map(|a| a.as_slice()).unwrap_or(&[]);
        let (types, parents, backends, names) = (arr("/nodes/nodeType"), arr("/nodes/parentIndex"), arr("/nodes/backendNodeId"), arr("/nodes/nodeName"));
        let (node_index, styles, texts) = (arr("/layout/nodeIndex"), arr("/layout/styles"), arr("/layout/text"));
        let mut best: BTreeMap<Request, (usize, u64)> = BTreeMap::new();
        for (i, ni) in node_index.iter().enumerate() {
            let Some(ni) = ni.as_u64().map(|n| n as usize) else { continue };
            let Some(style) = styles.get(i).and_then(|s| s.as_array()) else { continue };
            // Requested styles: content-visibility, then the four font properties.
            let st = |k: usize| s(style.get(k)).to_string();
            if s(names.get(ni)) == "HTML" {
                self.root = Some(st(1)).filter(|f| !f.is_empty());
            }
            if types.get(ni).and_then(|t| t.as_u64()) != Some(3) {
                continue;
            }
            let len = s(texts.get(i)).trim().chars().count();
            let parent = parents.get(ni).and_then(|p| p.as_i64()).filter(|p| *p >= 0).and_then(|p| backends.get(p as usize)).and_then(|b| b.as_u64());
            let (Some(parent), true) = (parent, len > 0) else { continue };
            let req = Request { family: st(1), weight: st(2), style: st(3), stretch: st(4) };
            if req.family.is_empty() || self.requests.contains_key(&req) {
                continue;
            }
            let e = best.entry(req).or_insert((0, parent));
            if len > e.0 {
                *e = (len, parent);
            }
        }
        best.into_iter()
            .map(|(req, (_, b))| {
                self.requests.insert(req.clone(), None);
                (req, b)
            })
            .collect()
    }

    /// No element to ask for `req` (gone since the snapshot): a later read asks again.
    pub fn forget(&mut self, req: &Request, doc_gen: u64) {
        if doc_gen == self.doc_gen && self.requests.get(req) == Some(&None) {
            self.requests.remove(req);
        }
    }

    /// The engine's answer for `req` (`CSS.getPlatformFontsForNode`). Packs the face that
    /// resolved it (through `emit`: asset key, mime, bytes) and returns whether the document's
    /// rules changed.
    pub fn on_fonts(&mut self, req: Request, doc_gen: u64, r: &Value, emit: &mut dyn FnMut(String, &'static str, Vec<u8>)) -> bool {
        if doc_gen != self.doc_gen || self.files.is_none() {
            return false;
        }
        // The engine never waits on the host's files: a request answered before they are
        // ready is asked again by a later read (the caller marks one due).
        if self.files.as_mut().is_some_and(|f| !f.ready()) {
            self.requests.remove(&req);
            self.waiting = true;
            return false;
        }
        let fonts = r.get("fonts").and_then(|f| f.as_array()).map(|a| a.as_slice()).unwrap_or(&[]);
        // macOS's system UI faces (PostScript names starting with "."): pages cannot name them
        // and CoreText renders them with size-specific tracking no web font gets, so a packed
        // copy would not render as recorded. The request stays the viewer's.
        let resolved = resolving_face(&families(&req.family), fonts).filter(|ps| !ps.starts_with('.'));
        if let Some(ps) = &resolved
            && !self.faces.contains_key(ps)
        {
            let packed = self.files.as_mut().and_then(|f| f.face(ps)).map(|face| {
                let key = hex::encode(&Sha256::digest(&face.bytes)[..8]);
                emit(key.clone(), face.mime, face.bytes);
                // The face's source: the viewer's own copy of it by PostScript name (rendered by
                // its platform, as the recorded one was), else the packed bytes.
                let local = if face.variable { String::new() } else { format!("local({}),", quote(ps)) };
                (format!("{local}url(\"dcast://a/{key}\")"), face.desc)
            });
            self.faces.insert(ps.clone(), packed);
        }
        self.requests.insert(req, Some(resolved));
        self.rebuild()
    }

    /// The document's rules from what is resolved so far. Returns whether they changed.
    pub fn rebuild(&mut self) -> bool {
        // Each request maps its first platform family (web font families are the page's own)
        // to its face. Two requests that map one name to different faces under the same
        // descriptors prove the name unavailable on the platform (an available name resolves to
        // one face): it is shadowed by a face that never loads, and those requests map their
        // next name. Each pass moves past at least one name, so this ends.
        let webfonts = &self.webfonts;
        let mut unavailable: BTreeSet<String> = BTreeSet::new();
        let resolved: Vec<(Vec<String>, (String, String))> = self
            .requests
            .iter()
            .filter_map(|(req, r)| {
                let ps = r.as_ref()?.as_ref()?;
                Some((families(&req.family), self.faces.get(ps)?.clone()?))
            })
            .collect();
        let mut map: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for _ in 0..64 {
            map.clear();
            let mut conflict: Option<String> = None;
            for (fams, (key, desc)) in &resolved {
                let Some(name) = fams.iter().find(|f| !webfonts.contains(&f.to_ascii_lowercase()) && !unavailable.contains(&f.to_ascii_lowercase())) else { continue };
                let faces = map.entry(name.clone()).or_default();
                match faces.get(desc) {
                    Some(k) if k != key => {
                        if !GENERICS.contains(&name.as_str()) {
                            conflict = Some(name.to_ascii_lowercase());
                        }
                    }
                    _ => {
                        faces.insert(desc.clone(), key.clone());
                    }
                }
            }
            match conflict {
                Some(n) => {
                    unavailable.insert(n);
                }
                None => break,
            }
        }
        let mut css = String::new();
        if let Some(root) = &self.root {
            css.push_str(&format!(":where(:root){{font-family:{root}}}"));
        }
        for n in &unavailable {
            css.push_str(&format!("@font-face{{font-family:{};src:local(\"dc-none\")}}", quote(n)));
        }
        for (name, faces) in &map {
            let family = if GENERICS.contains(&name.as_str()) { format!("dc-{name}") } else { name.clone() };
            for (desc, key) in faces {
                css.push_str(&format!("@font-face{{font-family:{};src:{key};{desc}}}", quote(&family)));
            }
            // Chrome on macOS parses `BlinkMacSystemFont` as `system-ui` (and computes it so):
            // the page wrote the name, which a replay elsewhere resolves as a family.
            if name == "system-ui" {
                for (desc, key) in faces {
                    css.push_str(&format!("@font-face{{font-family:BlinkMacSystemFont;src:{key};{desc}}}"));
                }
            }
        }
        let css = (!map.is_empty() || !unavailable.is_empty()).then_some(css);
        let changed = css != self.css;
        self.css = css;
        changed
    }
}

/// The family names of a computed `font-family` value, unquoted; generic keywords as written
/// (lowercase), a quoted `"system-ui"` (Chrome's computed form of `BlinkMacSystemFont`) as the
/// generic.
pub fn families(v: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut quoted = false;
    for c in v.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                quoted = true;
            }
            (None, ',') => {
                out.push(finish(&cur, quoted));
                cur.clear();
                quoted = false;
            }
            (None, c) => cur.push(c),
        }
    }
    out.push(finish(&cur, quoted));
    out.retain(|f| !f.is_empty());
    out
}

fn finish(cur: &str, quoted: bool) -> String {
    let t = cur.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = t.to_ascii_lowercase();
    if (!quoted && GENERICS.contains(&lower.as_str())) || (quoted && lower == "system-ui") { lower } else { t }
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The platform face that resolved a request, of the faces that rendered it: none when a web
/// font did (platform faces then only filled in characters it lacks). Otherwise the face named
/// by the earliest family of the list (by family or PostScript name); a generic's face carries
/// no name of the list, and is the one that rendered the most glyphs, the others being
/// per-character fallbacks.
fn resolving_face(fams: &[String], fonts: &[Value]) -> Option<String> {
    let field = |f: &Value, k: &str| f.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    if fonts.iter().any(|f| f.get("isCustomFont").and_then(|c| c.as_bool()) == Some(true)) {
        return None;
    }
    let named = fams.iter().find_map(|n| {
        fonts.iter().find(|f| field(f, "familyName").eq_ignore_ascii_case(n) || field(f, "postScriptName").eq_ignore_ascii_case(n))
    });
    let face = named.or_else(|| fonts.iter().max_by_key(|f| f.get("glyphCount").and_then(|g| g.as_u64()).unwrap_or(0)))?;
    Some(field(face, "postScriptName")).filter(|p| !p.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_computed_family_lists() {
        assert_eq!(families(r#"Verdana, Geneva, sans-serif"#), ["Verdana", "Geneva", "sans-serif"]);
        assert_eq!(families(r#""Segoe UI", "Noto Sans", Helvetica"#), ["Segoe UI", "Noto Sans", "Helvetica"]);
        assert_eq!(families(r#""system-ui", "sans-serif""#), ["system-ui", "sans-serif"]);
    }

    struct Files;
    impl FontFiles for Files {
        fn face(&mut self, ps: &str) -> Option<PlatformFace> {
            Some(PlatformFace { bytes: ps.as_bytes().to_vec(), mime: "font/ttf", desc: "font-weight:400;font-style:normal;font-stretch:100%".into(), variable: false })
        }
    }

    fn req(f: &str) -> Request {
        Request { family: f.into(), weight: "400".into(), style: "normal".into(), stretch: "100%".into() }
    }

    fn answer(st: &mut FontState, r: Request, fonts: Value) {
        st.on_fonts(r, 0, &json!({ "fonts": fonts }), &mut |_, _, _| {});
    }

    /// A name, a generic, and an unavailable name proved by two requests that resolve it
    /// differently.
    #[test]
    fn maps_names_and_shadows_unavailable_ones() {
        let mut st = FontState { files: Some(Box::new(Files)), ..Default::default() };
        let face = |fam: &str, ps: &str, n: u64| json!({ "familyName": fam, "postScriptName": ps, "isCustomFont": false, "glyphCount": n });
        answer(&mut st, req("Verdana, sans-serif"), json!([face("Verdana", "Verdana", 9), face("Apple Color Emoji", "AppleColorEmoji", 1)]));
        answer(&mut st, req("system-ui"), json!([face("Inter", "Inter-Regular", 9)]));
        answer(&mut st, req("-apple-system, sans-serif"), json!([face(".SF NS", ".SFNS-Regular", 9)]));
        answer(&mut st, req("Nope, serif"), json!([face("Times", "Times-Roman", 9)]));
        answer(&mut st, req("Nope, monospace"), json!([face("Courier", "Courier", 9)]));
        st.webfonts.insert("web".into());
        answer(&mut st, req("Web, Verdana"), json!([face("Verdana", "Verdana", 9)]));
        answer(&mut st, req("Web, serif"), json!([json!({ "familyName": "Web", "postScriptName": "Web", "isCustomFont": true, "glyphCount": 9 })]));
        let css = st.css.clone().unwrap();
        let key = |ps: &str| hex::encode(&Sha256::digest(ps.as_bytes())[..8]);
        assert!(css.contains(&format!("@font-face{{font-family:\"Verdana\";src:local(\"Verdana\"),url(\"dcast://a/{}\")", key("Verdana"))), "{css}");
        assert!(css.contains(&format!("font-family:\"dc-system-ui\";src:local(\"Inter-Regular\"),url(\"dcast://a/{}\")", key("Inter-Regular"))), "{css}");
        assert!(css.contains(&format!("font-family:BlinkMacSystemFont;src:local(\"Inter-Regular\"),url(\"dcast://a/{}\")", key("Inter-Regular"))), "{css}");
        assert!(!css.contains("SFNS") && !css.contains("apple-system"), "{css}");
        assert!(css.contains("@font-face{font-family:\"nope\";src:local(\"dc-none\")}"), "{css}");
        assert!(css.contains(&format!("font-family:\"dc-serif\";src:local(\"Times-Roman\"),url(\"dcast://a/{}\")", key("Times-Roman"))), "{css}");
        assert!(css.contains(&format!("font-family:\"dc-monospace\";src:local(\"Courier\"),url(\"dcast://a/{}\")", key("Courier"))), "{css}");
        assert!(!css.contains(&key("AppleColorEmoji")) && !css.contains("Web"), "{css}");
    }
}
