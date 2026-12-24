//! `data:` URLs as assets.
//!
//! A `data:` URL in a subresource position (CSS text, a `style` attribute, a subresource
//! attribute of `domcast_format::subresource_attr`) is a URL whose bytes are in the URL itself.
//! Packed, its decoded bytes become a content-addressed asset with the URL's MIME type and the
//! value becomes `dcast://a/<hash>`: a repeated image costs its bytes once.
//!
//! Writers keep `data:` URLs inline (they are self-contained, `domcast_format::urls`): per-asset
//! gzip loses the context many small images share in one stylesheet. `opt` packs them as assets
//! only when that makes the file smaller (e.g. an image used in several attributes).

use domcast_format::{
    DcastEvent, DomNode, ElementIndex, EventPayload, FrameSnapshot, SheetTexts, UrlAttr, format_srcset, map_css_urls,
    parse_srcset, subresource_attr,
};
use base64::Engine;

/// Whether `url` is a `data:` URL (ASCII case-insensitive scheme, leading whitespace allowed).
pub fn is_data_url(url: &str) -> bool {
    url.trim_start().get(..5).is_some_and(|s| s.eq_ignore_ascii_case("data:"))
}

/// MIME type and bytes of a `data:` URL (RFC 2397). The `#fragment`, if any, is not data.
/// The MIME type is lowercase, without parameters; absent means `text/plain`.
pub fn decode_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let u = url.trim();
    if !is_data_url(u) {
        return None;
    }
    let u = u.split_once('#').map(|(d, _)| d).unwrap_or(u);
    let (head, data) = u[5..].split_once(',')?;
    let mut params = head.split(';').map(str::trim);
    let mime = params.next().unwrap_or("").to_ascii_lowercase();
    let base64 = params.any(|p| p.eq_ignore_ascii_case("base64"));
    let bytes = percent_decode(data);
    let bytes = if base64 {
        let clean: Vec<u8> = bytes.into_iter().filter(|b| !b.is_ascii_whitespace()).collect();
        let e = &base64::engine::general_purpose::STANDARD;
        let lenient = &base64::engine::general_purpose::STANDARD_NO_PAD;
        e.decode(&clean)
            .or_else(|_| lenient.decode(clean.strip_suffix(b"==").or(clean.strip_suffix(b"=")).unwrap_or(&clean)))
            .ok()?
    } else {
        bytes
    };
    let mime = if mime.is_empty() || !mime.contains('/') { "text/plain".into() } else { mime };
    Some((mime, bytes))
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (b.get(i + 1).and_then(|&c| hex(c)), b.get(i + 2).and_then(|&c| hex(c)))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn has_data_url(s: &str) -> bool {
    s.as_bytes().windows(5).any(|w| w.eq_ignore_ascii_case(b"data:"))
}

/// Finds the `data:` URLs of a sequence of events, in timeline order (feed every event).
/// `f` gets each URL exactly as the URL rewrite sees it and returns its replacement (`None`
/// keeps it).
#[derive(Debug, Default, Clone)]
pub struct DataUrls {
    texts: SheetTexts,
    elements: ElementIndex,
}

impl DataUrls {
    pub fn visit_event(&mut self, ev: &mut DcastEvent, f: &mut impl FnMut(&str) -> Option<String>) {
        // Stylesheet texts: sheet records, `<style>` text, `css` event texts.
        self.texts.visit_event(ev, &mut |css: &mut String| css_text(css, f));
        match &mut ev.payload {
            EventPayload::Kf(kf) => {
                self.elements = ElementIndex::default();
                self.elements.add_tree(&kf.frame.tree);
                frame(&mut kf.frame, f);
            }
            EventPayload::Mut(m) => {
                for a in &mut m.add {
                    self.elements.add_tree(&a.n);
                    node(&mut a.n, f);
                }
                for (id, name, val) in &mut m.attr {
                    let Some(v) = val else { continue };
                    if name.eq_ignore_ascii_case("style") {
                        css_text(v, f);
                    } else {
                        attr(self.elements.subresource_attr(*id, name), v, f);
                    }
                }
            }
            EventPayload::Css(c) => {
                if let Some(rule) = &mut c.rule {
                    css_text(rule, f);
                }
            }
            _ => {}
        }
    }
}

fn css_text(css: &mut String, f: &mut impl FnMut(&str) -> Option<String>) {
    if !has_data_url(css) {
        return;
    }
    let out = map_css_urls(css, |u| {
        let u = u.trim();
        Some(if is_data_url(u) { f(u).unwrap_or_else(|| u.to_string()) } else { u.to_string() })
    });
    if out != *css {
        *css = out;
    }
}

fn attr(kind: UrlAttr, v: &mut String, f: &mut impl FnMut(&str) -> Option<String>) {
    if !has_data_url(v) {
        return;
    }
    match kind {
        UrlAttr::None => {}
        UrlAttr::Single => {
            if is_data_url(v)
                && let Some(new) = f(v)
            {
                *v = new;
            }
        }
        UrlAttr::Srcset => {
            let mut cands = parse_srcset(v);
            let mut changed = false;
            for c in &mut cands {
                if is_data_url(&c.url)
                    && let Some(new) = f(&c.url)
                {
                    c.url = new;
                    changed = true;
                }
            }
            if changed {
                *v = format_srcset(&cands);
            }
        }
    }
}

/// Attributes of a tree (its stylesheet texts are visited by [`SheetTexts`]).
fn frame(fr: &mut FrameSnapshot, f: &mut impl FnMut(&str) -> Option<String>) {
    node(&mut fr.tree, f);
}

fn node(n: &mut DomNode, f: &mut impl FnMut(&str) -> Option<String>) {
    match n {
        DomNode::Element { tag, attrs, children, ns, .. } => {
            let tag = tag.to_ascii_lowercase();
            for (k, v) in attrs.iter_mut() {
                let lk = k.to_ascii_lowercase();
                if lk == "style" {
                    css_text(v, f);
                } else {
                    attr(subresource_attr(&tag, &lk, *ns), v, f);
                }
            }
            for c in children {
                node(c, f);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                node(c, f);
            }
        }
        DomNode::Frame { frame: fr, .. } => frame(fr, f),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_base64_and_percent_encoded_urls() {
        assert_eq!(decode_data_url("data:image/png;base64,iVBORw=="), Some(("image/png".into(), vec![0x89, 0x50, 0x4e, 0x47])));
        assert_eq!(decode_data_url("DATA:image/png;BASE64,iVBO Rw"), Some(("image/png".into(), vec![0x89, 0x50, 0x4e, 0x47])));
        assert_eq!(
            decode_data_url("data:image/svg+xml;charset=utf8,%3Csvg%3E%3C/svg%3E#icon"),
            Some(("image/svg+xml".into(), b"<svg></svg>".to_vec()))
        );
        assert_eq!(decode_data_url("data:,hi"), Some(("text/plain".into(), b"hi".to_vec())));
        assert_eq!(decode_data_url("data:image/png;base64"), None);
        assert_eq!(decode_data_url("https://x/a.png"), None);
    }
}
