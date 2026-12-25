//! The one rule for URLs in a recording: an attribute that makes a browser load something
//! (a subresource) must reference a packed asset (`dcast://a/<hash>`) or be self-contained;
//! anything else is removed. Recorders rewrite by it and verifiers check it, with the same
//! definitions. Navigation URLs (`<a href>`, `<form action>`) load nothing and are not
//! subresources.

use crate::{DomNode, Namespace};
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

/// How an attribute holds subresource URLs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlAttr {
    /// Not a subresource URL.
    None,
    /// One URL.
    Single,
    /// A `srcset`-style candidate list.
    Srcset,
}

/// Whether `attr` of element `tag` (both lowercase) is a URL the browser loads.
pub fn subresource_attr(tag: &str, attr: &str, ns: Option<Namespace>) -> UrlAttr {
    match (attr, tag) {
        ("srcset" | "imagesrcset", _) => UrlAttr::Srcset,
        ("background", _) => UrlAttr::Single,
        ("poster", "video") => UrlAttr::Single,
        ("src", "img" | "source" | "video" | "audio" | "track" | "embed" | "iframe" | "frame" | "input" | "script") => {
            UrlAttr::Single
        }
        ("data", "object") => UrlAttr::Single,
        // Every `<link>` loads (or may load) its href: icon, manifest, preload, prefetch, ...
        ("href", "link") => UrlAttr::Single,
        ("href" | "xlink:href", t) if ns == Some(Namespace::Svg) && t != "a" => UrlAttr::Single,
        _ => UrlAttr::None,
    }
}

/// URL attributes that do nothing in a replay and are removed: a replay is a closed,
/// script-free document, and its stylesheets are inline, so every remaining `<link>` (preload,
/// prefetch, modulepreload, preconnect, icon, manifest, ...) affects nothing it shows. Kept, a
/// player would only try to fetch through them.
pub fn inert_in_replay(tag: &str, attr: &str) -> bool {
    tag == "link" && matches!(attr, "href" | "imagesrcset" | "imagesizes")
}

/// A URL that needs nothing from outside the recording: empty, same-document `#fragment`,
/// `data:`, a packed `dcast:` asset, or `about:blank`.
pub fn is_self_contained_url(url: &str) -> bool {
    let u = url.trim();
    let lower = u.get(..6).unwrap_or(u).to_ascii_lowercase();
    u.is_empty()
        || u.starts_with('#')
        || lower.starts_with("data:")
        || lower.starts_with("dcast:")
        || u.eq_ignore_ascii_case("about:blank")
}

/// Element ids -> (lowercase tag, namespace), so attribute mutations (which carry only an id)
/// get the same rule as attributes in trees. Feed every keyframe tree and added node in order.
#[derive(Debug, Default, Clone)]
pub struct ElementIndex(HashMap<u32, (String, Option<Namespace>)>);

impl ElementIndex {
    pub fn add_tree(&mut self, root: &DomNode) {
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            match n {
                DomNode::Element { id, tag, ns, children, .. } => {
                    self.0.insert(*id, (tag.to_ascii_lowercase(), *ns));
                    stack.extend(children);
                }
                DomNode::ShadowRoot { children, .. } => stack.extend(children),
                DomNode::Frame { frame, .. } => stack.push(&frame.tree),
                _ => {}
            }
        }
    }

    /// Lowercase tag of element `id`.
    pub fn tag(&self, id: u32) -> Option<&str> {
        self.0.get(&id).map(|(t, _)| t.as_str())
    }

    /// How attribute `attr` of element `id` holds subresource URLs.
    pub fn subresource_attr(&self, id: u32, attr: &str) -> UrlAttr {
        match self.0.get(&id) {
            Some((tag, ns)) => subresource_attr(tag, &attr.to_ascii_lowercase(), *ns),
            None => UrlAttr::None,
        }
    }
}

/// A URL-bearing token in CSS text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CssUrl {
    /// Byte range of the whole token (`url(...)` or the quoted string).
    pub range: std::ops::Range<usize>,
    pub url: String,
    /// `url(...)` (else a string token: `image-set("a.png" 1x)`, `src("f.woff")`, `@import "x"`).
    pub is_url_fn: bool,
}

/// Every URL in CSS text: `url(...)` (quoted or not), and string tokens that are URLs by
/// position: inside `image-set()` / `-webkit-image-set()` / `src()`, or an `@import` prelude.
/// Comments and other strings are skipped.
pub fn css_urls(css: &str) -> Vec<CssUrl> {
    let b = css.as_bytes();
    let mut out = Vec::new();
    let mut fns: Vec<String> = Vec::new();
    let mut in_import = false;
    let mut i = 0;
    let ident_before = |end: usize| -> String {
        let mut start = end;
        while start > 0 && (b[start - 1].is_ascii_alphanumeric() || b[start - 1] == b'-' || b[start - 1] == b'_') {
            start -= 1;
        }
        css[start..end].to_ascii_lowercase()
    };
    while i < b.len() {
        match b[i] {
            // An escape makes the next character part of an identifier, never syntax (Tailwind
            // selectors like `.bg-\[url\(\"…\"\)\]` must not open strings or functions).
            b'\\' => {
                i += 1 + css[(i + 1).min(b.len())..].chars().next().map(|c| c.len_utf8()).unwrap_or(0);
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = css[i + 2..].find("*/").map(|e| i + 2 + e + 2).unwrap_or(b.len());
                continue;
            }
            b'@' if css[i..].len() >= 7 && css[i + 1..i + 7].eq_ignore_ascii_case("import") => {
                in_import = true;
                i += 7;
                continue;
            }
            b';' | b'{' | b'}' if fns.is_empty() => in_import = false,
            q @ (b'"' | b'\'') => {
                let start = i;
                i += 1;
                let mut val = String::new();
                while i < b.len() && b[i] != q {
                    if b[i] == b'\\' && i + 1 < b.len() {
                        i += 1;
                    }
                    let ch = css[i..].chars().next().unwrap_or(' ');
                    val.push(ch);
                    i += ch.len_utf8();
                }
                i = (i + 1).min(b.len());
                let ctx = fns.last().map(|f| f.as_str());
                if matches!(ctx, Some("image-set" | "-webkit-image-set" | "src")) || (in_import && fns.is_empty()) {
                    out.push(CssUrl { range: start..i, url: val, is_url_fn: false });
                }
                continue;
            }
            b'(' => {
                let name = ident_before(i);
                if name == "url" {
                    let start = i - 3;
                    let mut j = i + 1;
                    while j < b.len() && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    let (url, end) = if j < b.len() && (b[j] == b'"' || b[j] == b'\'') {
                        // Quoted: the string, then the closing parenthesis.
                        let q = b[j];
                        let mut k = j + 1;
                        let mut val = String::new();
                        while k < b.len() && b[k] != q {
                            if b[k] == b'\\' && k + 1 < b.len() {
                                k += 1;
                            }
                            let ch = css[k..].chars().next().unwrap_or(' ');
                            val.push(ch);
                            k += ch.len_utf8();
                        }
                        let close = css[(k + 1).min(b.len())..].find(')').map(|e| k + 1 + e).unwrap_or(b.len());
                        (val, close)
                    } else {
                        // Unquoted: to the matching parenthesis (a URL like `javascript:f(1)` is
                        // taken whole, so nothing of it survives a rewrite).
                        let mut depth = 0usize;
                        let mut k = j;
                        while k < b.len() {
                            match b[k] {
                                b'(' => depth += 1,
                                b')' if depth == 0 => break,
                                b')' => depth -= 1,
                                _ => {}
                            }
                            k += 1;
                        }
                        (css[j..k].trim().to_string(), k)
                    };
                    out.push(CssUrl { range: start..(end + 1).min(b.len()), url, is_url_fn: true });
                    i = end + 1;
                    continue;
                }
                fns.push(name);
            }
            b')' => {
                fns.pop();
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Replaces every CSS URL (see [`css_urls`]) by `f(url)`, keeping its syntax; `None` empties it
/// (`url("")`, `""`): nothing is requested.
pub fn map_css_urls(css: &str, mut f: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(css.len());
    let mut last = 0;
    for u in css_urls(css) {
        out.push_str(&css[last..u.range.start]);
        let new = f(&u.url);
        if new.as_deref() == Some(u.url.as_str()) {
            // Unchanged: keep the original token text.
            out.push_str(&css[u.range.clone()]);
            last = u.range.end;
            continue;
        }
        let new = new.unwrap_or_default().replace('\\', "\\\\").replace('"', "\\\"");
        if u.is_url_fn {
            out.push_str(&format!("url(\"{new}\")"));
        } else {
            out.push_str(&format!("\"{new}\""));
        }
        last = u.range.end;
    }
    out.push_str(&css[last..]);
    out
}

/// A font source whose `url()` was emptied (the browser never loaded it) is no source. A
/// `@font-face` left with none rendered nothing: it is removed (in a replay it would fail at once
/// instead of staying unloaded). In a face with a packed or self-contained source, or a
/// `local()` fallback, `local("")`, which names no font, takes the place of each emptied one:
/// WebKit loads the page itself as the font for a `url("")`.
pub fn drop_dead_font_sources(css: &str) -> String {
    let lower = css.to_ascii_lowercase();
    let b = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut last = 0;
    let mut from = 0;
    while let Some(rel) = lower[from..].find("@font-face") {
        let start = from + rel;
        let Some(open) = css[start..].find('{').map(|o| start + o) else { break };
        // Matching brace, skipping strings, comments and escapes.
        let (mut depth, mut i, mut end) = (0usize, open, None);
        while i < b.len() {
            match b[i] {
                b'\\' => i += 1,
                b'"' | b'\'' => {
                    let q = b[i];
                    i += 1;
                    while i < b.len() && b[i] != q {
                        if b[i] == b'\\' {
                            i += 1;
                        }
                        i += 1;
                    }
                }
                b'/' if b.get(i + 1) == Some(&b'*') => {
                    i = css[i + 2..].find("*/").map(|e| i + 2 + e + 1).unwrap_or(b.len());
                }
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i + 1);
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        let Some(end) = end else { break };
        let block = &css[start..end];
        let usable = css_urls(block).iter().any(|u| !u.url.trim().is_empty())
            || block.to_ascii_lowercase().contains("local(");
        out.push_str(&css[last..start]);
        if usable {
            out.push_str(&EMPTY_FONT_SOURCE.replace_all(block, r#"local("")"#));
        }
        last = end;
        from = end;
    }
    out.push_str(&css[last..]);
    out
}

/// An emptied `url()` with its `format()`/`tech()` hints (as in the player's sanitizeCss).
static EMPTY_FONT_SOURCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)url\(\s*(?:""|'')?\s*\)(?:\s*(?:format|tech)\([^)]*\))*"#).unwrap());

/// One `srcset` candidate: URL and its descriptor (`2x`, `640w`, or empty).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrcsetCandidate {
    pub url: String,
    pub descriptor: String,
}

/// Parses a `srcset` attribute (WHATWG "parse a srcset attribute": URLs end at whitespace, so
/// commas inside `data:` URLs are kept; a URL's trailing commas end the candidate).
pub fn parse_srcset(input: &str) -> Vec<SrcsetCandidate> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == ',') {
            i += 1;
        }
        if i >= chars.len() {
            return out;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        let mut url: String = chars[start..i].iter().collect();
        let mut descriptor = String::new();
        if url.ends_with(',') {
            url = url.trim_end_matches(',').to_string();
        } else {
            // Descriptors run to the next comma outside parentheses.
            let mut depth = 0usize;
            while i < chars.len() {
                match chars[i] {
                    '(' => depth += 1,
                    ')' => depth = depth.saturating_sub(1),
                    ',' if depth == 0 => {
                        i += 1;
                        break;
                    }
                    _ => {}
                }
                descriptor.push(chars[i]);
                i += 1;
            }
        }
        if !url.is_empty() {
            out.push(SrcsetCandidate {
                url,
                descriptor: descriptor.split_whitespace().collect::<Vec<_>>().join(" "),
            });
        }
    }
}

/// Serializes candidates back into a `srcset` value.
pub fn format_srcset(candidates: &[SrcsetCandidate]) -> String {
    candidates
        .iter()
        .map(|c| if c.descriptor.is_empty() { c.url.clone() } else { format!("{} {}", c.url, c.descriptor) })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Index just past the string, comment, escape or unquoted `url()` starting at `i`, or `i`
/// (the player's `skipToken`, sanitize.ts).
fn skip_css_token(b: &[u8], i: usize) -> usize {
    let c = b[i];
    if (c == b'u' || c == b'U') && b.len() >= i + 4 && b[i..i + 4].eq_ignore_ascii_case(b"url(") {
        let mut j = i + 4;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        if j < b.len() && b[j] != b'"' && b[j] != b'\'' {
            return b[i..].iter().position(|&x| x == b')').map_or(b.len(), |p| i + p + 1);
        }
    }
    match c {
        b'\\' => (i + 2).min(b.len()),
        b'"' | b'\'' => {
            let mut j = i + 1;
            while j < b.len() && b[j] != c {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            (j + 1).min(b.len())
        }
        b'/' if b.get(i + 1) == Some(&b'*') => {
            let rest = &b[i + 2..];
            rest.windows(2).position(|w| w == b"*/").map_or(b.len(), |p| i + 2 + p + 2)
        }
        _ => i,
    }
}

/// Rewrites pseudo-classes in style-rule selectors only, as the player does (SCHEMA §5): at-rule
/// preludes, declarations, strings, comments, escapes and states after a pseudo-element are left
/// alone. `map` gives the replacement for a pseudo-class name (lowercase, without `:`), or `None`
/// to keep it.
pub fn map_selector_pseudos(css: &str, map: impl Fn(&str) -> Option<String>) -> String {
    let b = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let (mut start, mut i) = (0, 0);
    while i < b.len() {
        let j = skip_css_token(b, i);
        if j > i {
            i = j;
            continue;
        }
        let c = b[i];
        i += 1;
        if matches!(c, b'{' | b';' | b'}') {
            let seg = &css[start..i];
            if c == b'{' && !seg.trim_start().starts_with('@') {
                out.push_str(&map_one_selector(seg, &map));
            } else {
                out.push_str(seg);
            }
            start = i;
        }
    }
    out.push_str(&css[start..]);
    out
}

fn map_one_selector(sel: &str, map: &impl Fn(&str) -> Option<String>) -> String {
    let b = sel.as_bytes();
    let mut out = String::with_capacity(sel.len());
    let (mut i, mut after_pseudo_element) = (0, false);
    while i < b.len() {
        let j = skip_css_token(b, i);
        if j > i {
            out.push_str(&sel[i..j]);
            i = j;
            continue;
        }
        let c = b[i];
        if c.is_ascii_whitespace() || matches!(c, b',' | b'>' | b'+' | b'~') {
            after_pseudo_element = false;
        }
        if c == b':' && b.get(i + 1) == Some(&b':') {
            after_pseudo_element = true;
            out.push_str("::");
            i += 2;
            continue;
        }
        if c == b':' {
            let n = b[i + 1..].iter().take_while(|x| x.is_ascii_alphanumeric() || **x == b'-' || **x == b'_').count();
            if let Some(to) = (!after_pseudo_element).then(|| map(&sel[i + 1..i + 1 + n].to_ascii_lowercase())).flatten() {
                out.push_str(&to);
                i += 1 + n;
                continue;
            }
        }
        let ch = sel[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srcset_keeps_commas_inside_data_urls() {
        let c = parse_srcset("data:image/png;base64,AAA= 1x, /b.png 2x,/c.png 640w, d.png");
        let urls: Vec<&str> = c.iter().map(|c| c.url.as_str()).collect();
        assert_eq!(urls, ["data:image/png;base64,AAA=", "/b.png", "/c.png", "d.png"]);
        assert_eq!(c[1].descriptor, "2x");
        assert_eq!(c[3].descriptor, "");
        assert_eq!(format_srcset(&c[1..3]), "/b.png 2x, /c.png 640w");
    }

    #[test]
    fn css_urls_include_image_set_import_and_src_strings() {
        let css = r#"/* url(/comment.png) */ .a { background: url(a.png), image-set("b.png" 1x, url('c.png') 2x); content: "not/a/url.png"; }
@import "d.css" screen; @font-face { src: url("e.woff2") format("woff2"), src("f.woff"); } .x { background: -webkit-image-set('g.png' 1x) }"#;
        let urls: Vec<String> = css_urls(css).into_iter().map(|u| u.url).collect();
        assert_eq!(urls, ["a.png", "b.png", "c.png", "d.css", "e.woff2", "f.woff", "g.png"]);
        let tricky: Vec<String> = css_urls("a{b:url('x(1).png')} c{d:url(javascript:alert(6))}").into_iter().map(|u| u.url).collect();
        assert_eq!(tricky, ["x(1).png", "javascript:alert(6)"]);
        // Escaped syntax in selectors (Tailwind arbitrary values) is identifier text.
        let tw = r#".bg-\[url\(\"\/static\/t\.png\"\)\,x\]{background-image:url(/static/t.png),linear-gradient(1deg,red 5%,blue)}"#;
        let urls: Vec<String> = css_urls(tw).into_iter().map(|u| u.url).collect();
        assert_eq!(urls, ["/static/t.png"]);
        let mapped = map_css_urls(css, |u| (u != "b.png").then(|| format!("dcast://a/{u}")));
        assert!(mapped.contains(r#"image-set("" 1x, url("dcast://a/c.png") 2x)"#), "{mapped}");
        assert!(mapped.contains(r#"@import "dcast://a/d.css" screen"#), "{mapped}");
        assert!(mapped.contains(r#"content: "not/a/url.png""#) && mapped.contains("url(/comment.png)"), "{mapped}");
    }

    #[test]
    fn font_sources_never_loaded_are_dropped() {
        let css = r#"a{x:y}@font-face{font-family:Geist Mono;src:url("")format("woff2");unicode-range:U+460-52F}@font-face{font-family:Geist Mono;src:url("dcast://a/ab")format("woff2")}@font-face{font-family:F Fallback;src:local("Arial");size-adjust:104%}@media (x){@font-face{font-family:G;src:url('')}}b{c:d}"#;
        let out = drop_dead_font_sources(css);
        assert_eq!(out.matches("@font-face").count(), 2, "{out}");
        assert!(out.contains("dcast://a/ab") && out.contains(r#"local("Arial")"#) && out.starts_with("a{x:y}") && out.ends_with("b{c:d}"), "{out}");
        assert!(out.contains("@media (x){}"), "{out}");
        // One of several sources never loaded (Font Awesome's woff2 + ttf): only that one goes.
        let fa = r#"@font-face{font-family:FA;src:url("dcast://a/ab")format("woff2"),url("") format("truetype") tech(variations)}i{background:url("")}"#;
        assert_eq!(drop_dead_font_sources(fa), r#"@font-face{font-family:FA;src:url("dcast://a/ab")format("woff2"),local("")}i{background:url("")}"#);
    }

    #[test]
    fn every_link_href_is_a_subresource_but_anchors_are_not() {
        assert_eq!(subresource_attr("link", "href", None), UrlAttr::Single);
        assert_eq!(subresource_attr("a", "href", None), UrlAttr::None);
        assert_eq!(subresource_attr("a", "href", Some(Namespace::Svg)), UrlAttr::None);
        assert_eq!(subresource_attr("use", "href", Some(Namespace::Svg)), UrlAttr::Single);
        assert_eq!(subresource_attr("link", "imagesrcset", None), UrlAttr::Srcset);
        assert!(is_self_contained_url("#icon") && is_self_contained_url("dcast://a/ab") && !is_self_contained_url("/favicon.ico"));
    }
}
