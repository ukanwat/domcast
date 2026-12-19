use domcast_format::{DcastDocument, DomNode, EventPayload};
use regex::Regex;
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

static CSS_URL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)url\(\s*(?:"([^"]*)"|'([^']*)'|([^)"']*))\s*\)"#).unwrap());

static FONT_FAMILY_DECL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)font-family\s*:\s*([^;}]+)").unwrap());

static FONT_FACE_BLOCK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)@font-face\s*\{[^}]*\}").unwrap());

const GENERIC_FAMILIES: &[&str] = &[
    "serif",
    "sans-serif",
    "monospace",
    "cursive",
    "fantasy",
    "system-ui",
    "ui-serif",
    "ui-sans-serif",
    "ui-monospace",
    "ui-rounded",
    "emoji",
    "math",
    "fangsong",
    "inherit",
    "initial",
    "unset",
    "revert",
    "revert-layer",
];

/// Rewrites CSS `url(...)` references using a lookup map of `old_url -> new_url`.
pub fn rewrite_css_asset_urls(css: &str, url_map: &HashMap<String, String>) -> String {
    if url_map.is_empty() {
        return css.to_string();
    }
    CSS_URL_RE
        .replace_all(css, |cap: &regex::Captures<'_>| {
            let inner = cap
                .get(1)
                .or_else(|| cap.get(2))
                .or_else(|| cap.get(3))
                .map(|m| m.as_str().trim())
                .unwrap_or("");
            if let Some(new_url) = url_map.get(inner) {
                format!("url(\"{new_url}\")")
            } else {
                cap[0].to_string()
            }
        })
        .into_owned()
}

/// Collects all normalized lowercase font-family names referenced outside `@font-face` blocks.
pub fn collect_used_font_families(doc: &DcastDocument) -> BTreeSet<String> {
    let mut used = BTreeSet::new();

    for ev in &doc.events {
        match &ev.payload {
            EventPayload::Kf(kf) => {
                for sheet in &kf.frame.sheets {
                    extract_families_from_css(&sheet.css, &mut used);
                }
                collect_families_from_node(&kf.frame.tree, &mut used);
            }
            EventPayload::Mut(m) => {
                for add in &m.add {
                    collect_families_from_node(&add.n, &mut used);
                }
                for (_id, name, val) in &m.attr {
                    if name.eq_ignore_ascii_case("style")
                        && let Some(v) = val
                    {
                        extract_families_from_decl(v, &mut used);
                    }
                }
            }
            EventPayload::Css(c) => {
                if let Some(css) = &c.css {
                    extract_families_from_css(css, &mut used);
                }
                if let Some(rule) = &c.rule {
                    extract_families_from_css(rule, &mut used);
                }
            }
            _ => {}
        }
    }

    used
}

fn collect_families_from_node(node: &DomNode, out: &mut BTreeSet<String>) {
    match node {
        DomNode::Element {
            tag,
            attrs,
            children,
            ..
        } => {
            if let Some(style) = attrs.get("style") {
                extract_families_from_decl(style, out);
            }
            if tag.eq_ignore_ascii_case("style") {
                for c in children {
                    if let DomNode::Text { text, .. } = c {
                        extract_families_from_css(text, out);
                    }
                }
            }
            for c in children {
                collect_families_from_node(c, out);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                collect_families_from_node(c, out);
            }
        }
        DomNode::Frame { frame, .. } => {
            for sheet in &frame.sheets {
                extract_families_from_css(&sheet.css, out);
            }
            collect_families_from_node(&frame.tree, out);
        }
        _ => {}
    }
}

fn extract_families_from_css(css: &str, out: &mut BTreeSet<String>) {
    // Strip `@font-face { ... }` blocks so a font doesn't mark itself as used.
    let without_faces = FONT_FACE_BLOCK_RE.replace_all(css, "");
    extract_families_from_decl(&without_faces, out);
}

fn extract_families_from_decl(text: &str, out: &mut BTreeSet<String>) {
    for cap in FONT_FAMILY_DECL_RE.captures_iter(text) {
        let list = &cap[1];
        for raw in list.split(',') {
            let norm = normalize_family_name(raw);
            if !norm.is_empty() && !GENERIC_FAMILIES.contains(&norm.as_str()) {
                out.insert(norm);
            }
        }
    }
}

fn normalize_family_name(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some(idx) = s.find("!important") {
        s = s[..idx].trim();
    }
    s = s.trim_matches('"').trim_matches('\'').trim();
    s.to_ascii_lowercase()
}

/// Removes `@font-face` blocks whose declared `font-family` is not in `used_families`.
/// Returns `(rewritten_css, pruned_count)`.
pub fn prune_unused_font_faces(css: &str, used_families: &BTreeSet<String>) -> (String, usize) {
    let mut pruned = 0usize;
    let out = FONT_FACE_BLOCK_RE
        .replace_all(css, |cap: &regex::Captures<'_>| {
            let block = &cap[0];
            if let Some(fam_cap) = FONT_FAMILY_DECL_RE.captures(block) {
                let fam = normalize_family_name(&fam_cap[1]);
                if !fam.is_empty() && !used_families.contains(&fam) {
                    pruned += 1;
                    return String::new();
                }
            }
            block.to_string()
        })
        .into_owned();
    (out, pruned)
}
