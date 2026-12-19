//! Stylesheet text as content-addressed assets (SCHEMA.md §3.1).
//!
//! On the wire (files and streams) every stylesheet text value is a `text/css` asset: the value
//! is exactly `dcast://a/<hash>`. The values are a sheet record's `css`, a `css` event's `css`,
//! and the text of a `<style>` element (its text children, in the tree, in `mut` adds and in
//! `mut` text updates). A `css` event's `rule` (one rule inserted into a sheet) is an edit of a
//! sheet, not a sheet's text, and stays inline. In memory ([`crate::DcastArchive`]) the text is
//! inline: decoding resolves the references, encoding makes them.

use crate::schema::{ASSET_URL_PREFIX, DcastDocument, DcastEvent, DomNode, EventPayload, FrameSnapshot};
use std::collections::HashSet;

pub const CSS_MIME: &str = "text/css";

/// The asset a stylesheet text value refers to, if the whole value is `dcast://a/<hash>`.
pub fn sheet_text_ref(v: &str) -> Option<&str> {
    let h = v.strip_prefix(ASSET_URL_PREFIX)?;
    ((16..=64).contains(&h.len()) && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))).then_some(h)
}

/// Visits every stylesheet text value of a sequence of events, in order. Remembers which text
/// nodes are `<style>` text, so text updates of them are found too.
#[derive(Debug, Default, Clone)]
pub struct SheetTexts {
    style_els: HashSet<u32>,
    style_texts: HashSet<u32>,
}

impl SheetTexts {
    pub fn visit_event(&mut self, ev: &mut DcastEvent, f: &mut impl FnMut(&mut String)) {
        match &mut ev.payload {
            EventPayload::Kf(k) => {
                self.style_els.clear();
                self.style_texts.clear();
                self.visit_frame(&mut k.frame, f);
            }
            EventPayload::Mut(m) => {
                for a in &mut m.add {
                    let in_style = self.style_els.contains(&a.p);
                    self.visit_node(&mut a.n, in_style, f);
                }
                for (id, text) in &mut m.txt {
                    if self.style_texts.contains(id) {
                        f(text);
                    }
                }
            }
            EventPayload::Css(c) => {
                if let Some(css) = &mut c.css {
                    f(css);
                }
            }
            _ => {}
        }
    }

    pub fn visit_frame(&mut self, frame: &mut FrameSnapshot, f: &mut impl FnMut(&mut String)) {
        for s in &mut frame.sheets {
            f(&mut s.css);
        }
        self.visit_node(&mut frame.tree, false, f);
    }

    fn visit_node(&mut self, n: &mut DomNode, in_style: bool, f: &mut impl FnMut(&mut String)) {
        match n {
            DomNode::Text { id, text } if in_style => {
                self.style_texts.insert(*id);
                f(text);
            }
            DomNode::Element { id, tag, children, .. } => {
                let style = tag.eq_ignore_ascii_case("style");
                if style {
                    self.style_els.insert(*id);
                }
                for c in children {
                    self.visit_node(c, style, f);
                }
            }
            DomNode::ShadowRoot { children, .. } => {
                for c in children {
                    self.visit_node(c, false, f);
                }
            }
            DomNode::Frame { frame, .. } => self.visit_frame(frame, f),
            _ => {}
        }
    }
}

/// Calls `f` on every stylesheet text value of a document.
pub fn for_each_sheet_text(doc: &mut DcastDocument, mut f: impl FnMut(&mut String)) {
    let mut texts = SheetTexts::default();
    for ev in &mut doc.events {
        texts.visit_event(ev, &mut f);
    }
}

/// Replaces every non-empty inline stylesheet text with a reference to it; `put` stores the
/// text as a `text/css` asset and returns its hash.
pub fn externalize(v: &mut String, put: &mut impl FnMut(&str) -> String) {
    if v.is_empty() || sheet_text_ref(v).is_some() {
        return;
    }
    *v = format!("{ASSET_URL_PREFIX}{}", put(v));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_value_is_a_reference() {
        assert_eq!(sheet_text_ref("dcast://a/0123456789abcdef"), Some("0123456789abcdef"));
        assert_eq!(sheet_text_ref("dcast://a/0123456789ABCDEF"), None);
        assert_eq!(sheet_text_ref("dcast://a/0123"), None);
        assert_eq!(sheet_text_ref(" dcast://a/0123456789abcdef"), None);
        assert_eq!(sheet_text_ref("a{background:url(dcast://a/0123456789abcdef)}"), None);
    }
}
