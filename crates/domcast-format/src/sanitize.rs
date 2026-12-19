use crate::codec::DcastArchive;
use crate::schema::{
    DcastDocument, DomNode, EventPayload, FLAG_SANITIZED, FrameSnapshot, StyleSheetRecord,
};
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// Element tags unconditionally dropped (including subtrees) per `SCHEMA.md` §5.
pub const FORBIDDEN_TAGS: &[&str] = &[
    "script", "noscript", "object", "embed", "applet", "base", "frame", "frameset",
];

/// Attributes checked for forbidden URI schemes (`javascript:`, `vbscript:`, `data:text/html`).
pub const URI_ATTRS: &[&str] = &[
    "href",
    "src",
    "xlink:href",
    "action",
    "formaction",
    "poster",
    "data",
];

static CSS_URL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)url\(\s*(?:"([^"]*)"|'([^']*)'|([^)"']*))\s*\)"#).unwrap());

/// Statistics describing what the sanitizer removed or neutralized.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SanitizeStats {
    pub dropped_elements: usize,
    pub stripped_attrs: usize,
    pub neutralized_uris: usize,
    pub neutralized_css_urls: usize,
}

impl SanitizeStats {
    pub fn total(&self) -> usize {
        self.dropped_elements
            + self.stripped_attrs
            + self.neutralized_uris
            + self.neutralized_css_urls
    }
}

pub fn is_forbidden_tag(tag: &str) -> bool {
    let lower = tag.trim().to_ascii_lowercase();
    FORBIDDEN_TAGS.contains(&lower.as_str())
}

pub fn is_forbidden_meta(attrs: &BTreeMap<String, String>) -> bool {
    attrs.iter().any(|(k, v)| {
        if k.eq_ignore_ascii_case("http-equiv") {
            let val = v.trim().to_ascii_lowercase();
            val == "refresh" || val == "content-security-policy"
        } else {
            false
        }
    })
}

pub fn is_forbidden_attr(tag: &str, attr_name: &str) -> bool {
    let lower = attr_name.trim().to_ascii_lowercase();
    if lower.starts_with("on") {
        return true;
    }
    if lower == "srcdoc" && tag.eq_ignore_ascii_case("iframe") {
        return true;
    }
    // Also defensively strip srcdoc on any element.
    if lower == "srcdoc" {
        return true;
    }
    false
}

pub fn is_uri_attr(attr_name: &str) -> bool {
    let lower = attr_name.trim().to_ascii_lowercase();
    URI_ATTRS.contains(&lower.as_str())
}

/// Normalizes a URI for scheme checks by removing ASCII whitespace and control chars.
fn normalize_uri_for_check(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

pub fn has_forbidden_uri(raw: &str) -> bool {
    let norm = normalize_uri_for_check(raw);
    norm.starts_with("javascript:")
        || norm.starts_with("vbscript:")
        || norm.starts_with("data:text/html")
}

pub fn is_external_http_url(raw: &str) -> bool {
    let norm = normalize_uri_for_check(raw);
    norm.starts_with("http://") || norm.starts_with("https://")
}

/// Extracts all raw URL values found inside CSS `url(...)` functions.
pub fn extract_css_urls(css: &str) -> Vec<String> {
    CSS_URL_RE
        .captures_iter(css)
        .map(|cap| {
            cap.get(1)
                .or_else(|| cap.get(2))
                .or_else(|| cap.get(3))
                .map(|m| m.as_str().trim().to_string())
                .unwrap_or_default()
        })
        .collect()
}

pub fn css_has_forbidden_uri(css: &str) -> bool {
    extract_css_urls(css).iter().any(|u| has_forbidden_uri(u))
}

/// Neutralizes forbidden schemes inside CSS `url(...)` declarations.
pub fn sanitize_css(css: &str, stats: &mut SanitizeStats) -> String {
    CSS_URL_RE
        .replace_all(css, |cap: &regex::Captures<'_>| {
            let inner = cap
                .get(1)
                .or_else(|| cap.get(2))
                .or_else(|| cap.get(3))
                .map(|m| m.as_str())
                .unwrap_or("");
            if has_forbidden_uri(inner) {
                stats.neutralized_css_urls += 1;
                r#"url("")"#.to_string()
            } else {
                cap[0].to_string()
            }
        })
        .into_owned()
}

fn sanitize_srcset(value: &str, stats: &mut SanitizeStats) -> Option<String> {
    let mut kept = Vec::new();
    let mut changed = false;
    for part in value.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let first_tok = trimmed.split_whitespace().next().unwrap_or("");
        if has_forbidden_uri(first_tok) {
            stats.neutralized_uris += 1;
            changed = true;
        } else {
            kept.push(trimmed);
        }
    }
    if changed {
        Some(kept.join(", "))
    } else {
        None
    }
}

/// Sanitizes an archive in place and marks `FLAG_SANITIZED`.
pub fn sanitize_archive(archive: &mut DcastArchive) -> SanitizeStats {
    let stats = sanitize_document(&mut archive.doc);
    archive.flags |= FLAG_SANITIZED;
    stats
}

/// Sanitizes an entire `DcastDocument` in place.
pub fn sanitize_document(doc: &mut DcastDocument) -> SanitizeStats {
    let mut stats = SanitizeStats::default();
    for event in &mut doc.events {
        match &mut event.payload {
            EventPayload::Kf(kf) => sanitize_frame(&mut kf.frame, &mut stats),
            EventPayload::Mut(mut_ev) => {
                mut_ev.add.retain_mut(|add| {
                    if let Some(clean) = sanitize_node(std::mem::replace(
                        &mut add.n,
                        DomNode::text(0, ""),
                    ), &mut stats) {
                        add.n = clean;
                        true
                    } else {
                        false
                    }
                });
                mut_ev.attr.retain_mut(|(_id, name, val)| {
                    if is_forbidden_attr("", name) {
                        stats.stripped_attrs += 1;
                        return false;
                    }
                    if let Some(v) = val.as_mut() {
                        if name.eq_ignore_ascii_case("http-equiv") {
                            let lower = v.trim().to_ascii_lowercase();
                            if lower == "refresh" || lower == "content-security-policy" {
                                stats.stripped_attrs += 1;
                                return false;
                            }
                        }
                        if is_uri_attr(name) && has_forbidden_uri(v) {
                            stats.neutralized_uris += 1;
                            *val = None;
                        } else if name.eq_ignore_ascii_case("srcset") {
                            if let Some(cleaned) = sanitize_srcset(v, &mut stats) {
                                *v = cleaned;
                            }
                        } else if name.eq_ignore_ascii_case("style") {
                            *v = sanitize_css(v, &mut stats);
                        }
                    }
                    true
                });
            }
            EventPayload::Css(css_ev) => {
                if let Some(css) = css_ev.css.as_mut() {
                    *css = sanitize_css(css, &mut stats);
                }
                if let Some(rule) = css_ev.rule.as_mut() {
                    *rule = sanitize_css(rule, &mut stats);
                }
            }
            _ => {}
        }
    }
    stats
}

pub fn sanitize_frame(frame: &mut FrameSnapshot, stats: &mut SanitizeStats) {
    for sheet in &mut frame.sheets {
        sanitize_stylesheet(sheet, stats);
    }
    let orig = std::mem::replace(&mut frame.tree, DomNode::element(0, "#doc"));
    if let Some(clean) = sanitize_node(orig, stats) {
        frame.tree = clean;
    } else {
        frame.tree = DomNode::element(0, "#doc");
    }
}

pub fn sanitize_stylesheet(sheet: &mut StyleSheetRecord, stats: &mut SanitizeStats) {
    sheet.css = sanitize_css(&sheet.css, stats);
}

/// Sanitizes a `DomNode` subtree. Returns `None` if the root node itself must be dropped.
pub fn sanitize_node(node: DomNode, stats: &mut SanitizeStats) -> Option<DomNode> {
    match node {
        DomNode::Element {
            id,
            tag,
            attrs,
            children,
            ns,
        } => {
            if is_forbidden_tag(&tag) {
                stats.dropped_elements += 1;
                return None;
            }
            if tag.eq_ignore_ascii_case("meta") && is_forbidden_meta(&attrs) {
                stats.dropped_elements += 1;
                return None;
            }

            let mut clean_attrs = BTreeMap::new();
            for (k, v) in attrs {
                if is_forbidden_attr(&tag, &k) {
                    stats.stripped_attrs += 1;
                    continue;
                }
                if is_uri_attr(&k) && has_forbidden_uri(&v) {
                    stats.neutralized_uris += 1;
                    continue;
                }
                if k.eq_ignore_ascii_case("srcset")
                    && let Some(cleaned) = sanitize_srcset(&v, stats)
                {
                    if !cleaned.is_empty() {
                        clean_attrs.insert(k, cleaned);
                    }
                    continue;
                }
                if k.eq_ignore_ascii_case("style") {
                    clean_attrs.insert(k, sanitize_css(&v, stats));
                    continue;
                }
                clean_attrs.insert(k, v);
            }

            let mut clean_children = Vec::with_capacity(children.len());
            for child in children {
                if let Some(c) = sanitize_node(child, stats) {
                    clean_children.push(c);
                }
            }

            // Also neutralize text inside `<style>` elements (e.g. inline `url(javascript:...)`).
            if tag.eq_ignore_ascii_case("style") {
                for child in &mut clean_children {
                    if let DomNode::Text { text, .. } = child {
                        *text = sanitize_css(text, stats);
                    }
                }
            }

            Some(DomNode::Element {
                id,
                tag,
                attrs: clean_attrs,
                children: clean_children,
                ns,
            })
        }
        DomNode::ShadowRoot {
            id,
            mode,
            sheets,
            children,
        } => {
            let clean_children = children
                .into_iter()
                .filter_map(|c| sanitize_node(c, stats))
                .collect();
            Some(DomNode::ShadowRoot {
                id,
                mode,
                sheets,
                children: clean_children,
            })
        }
        DomNode::Frame { id, mut frame } => {
            sanitize_frame(&mut frame, stats);
            Some(DomNode::Frame { id, frame })
        }
        other => Some(other),
    }
}
