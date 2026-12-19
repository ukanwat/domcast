//! Element and word counts of a page state, defined like the real-site fidelity harness
//! (`domcast-cdp/tests/live_sites.rs`): elements per tag (sanitizer-dropped tags and policy
//! `<meta>` excluded) and whitespace-separated words of text outside style/script/template.
//! Used to compare a recording's replayed end state with the engine's final state read, and
//! recordings of the same page made by different hosts.

use domcast_format::{DcastArchive, DomNode, reconstruct_at};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const SANITIZED: &[&str] = &["script", "noscript", "object", "embed", "applet", "base", "frame", "frameset"];
const NON_TEXT: &[&str] = &["style", "script", "noscript", "template"];

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Metrics {
    pub elements: usize,
    pub words: usize,
    pub tags: BTreeMap<String, usize>,
    /// SHA-256 of the sorted word multiset: equal digests mean the same words, same counts.
    #[serde(rename = "wordsDigest")]
    pub words_digest: String,
}

fn is_policy_meta(tag: &str, attrs: &BTreeMap<String, String>) -> bool {
    tag == "meta"
        && attrs.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("http-equiv")
                && matches!(v.to_ascii_lowercase().as_str(), "refresh" | "content-security-policy")
        })
}

fn walk(n: &DomNode, tags: &mut BTreeMap<String, usize>, words: &mut BTreeMap<String, usize>, text_ok: bool) {
    match n {
        DomNode::Element { tag, attrs, children, .. } => {
            let tag = tag.to_ascii_lowercase();
            if SANITIZED.contains(&tag.as_str()) || tag == "#doc" && children.is_empty() {
                return;
            }
            if tag != "#doc" && !is_policy_meta(&tag, attrs) {
                *tags.entry(tag.clone()).or_insert(0) += 1;
            }
            for c in children {
                walk(c, tags, words, text_ok && !NON_TEXT.contains(&tag.as_str()));
            }
        }
        DomNode::Text { text, .. } if text_ok => {
            for w in text.split_whitespace() {
                *words.entry(w.to_string()).or_insert(0) += 1;
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                walk(c, tags, words, text_ok);
            }
        }
        DomNode::Frame { frame, .. } => walk(&frame.tree, tags, words, true),
        _ => {}
    }
}

/// Metrics of a page state tree (a keyframe's or the engine's final state read).
pub fn tree_metrics(tree: &DomNode) -> Metrics {
    let (mut tags, mut words) = (BTreeMap::new(), BTreeMap::new());
    walk(tree, &mut tags, &mut words, true);
    let mut h = Sha256::new();
    for (w, n) in &words {
        h.update(n.to_string().as_bytes());
        h.update(b"\x00");
        h.update(w.as_bytes());
        h.update(b"\x00");
    }
    Metrics {
        elements: tags.values().sum(),
        words: words.values().sum(),
        tags,
        words_digest: hex::encode(h.finalize()),
    }
}

/// Metrics of a `.dcast` recording's end state (what a player shows at the last instant).
pub fn archive_end_metrics(archive: &DcastArchive) -> Result<Metrics, String> {
    let doc = &archive.doc;
    let end = doc.events.iter().map(|e| e.t).max().unwrap_or(0).max(doc.meta.duration_ms);
    let vd = reconstruct_at(doc, end).map_err(|e| e.to_string())?;
    Ok(tree_metrics(&vd.to_frame_snapshot().tree))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_elements_and_words_like_the_fidelity_harness() {
        let mut body = DomNode::element(3, "body");
        if let DomNode::Element { children, .. } = &mut body {
            children.push(DomNode::Text { id: 4, text: " hello  world ".into() });
            let mut style = DomNode::element(5, "style");
            if let DomNode::Element { children, .. } = &mut style {
                children.push(DomNode::Text { id: 6, text: "a{color:red}".into() });
            }
            children.push(style);
            children.push(DomNode::element(7, "script"));
        }
        let mut html = DomNode::element(2, "html");
        if let DomNode::Element { children, .. } = &mut html {
            children.push(body);
        }
        let mut doc = DomNode::element(1, "#doc");
        if let DomNode::Element { children, .. } = &mut doc {
            children.push(html);
        }
        let m = tree_metrics(&doc);
        assert_eq!(m.elements, 3, "html, body, style (script dropped, #doc not counted)");
        assert_eq!(m.words, 2);
        assert_eq!(m.tags.get("style"), Some(&1));
    }
}
