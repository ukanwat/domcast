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

static PSEUDO_HOVER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r":(hover|focus-visible|focus|active)\b").unwrap());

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

/// Augments `:hover`, `:focus`, `:focus-visible`, and `:active` selectors so virtual
/// cursor playback triggers the matching `.dc-hover`, `.dc-focus`, `.dc-active` classes.
pub fn rewrite_pseudo_states(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let chars: Vec<char> = css.chars().collect();
    let mut i = 0;
    let mut selector_start = 0;
    let mut brace_depth = 0usize;
    let mut in_comment = false;
    let mut quote: Option<char> = None;

    // Track whether each open brace level is a rule block (declarations) vs at-rule group (@media etc.).
    let mut block_is_at_group: Vec<bool> = Vec::new();

    while i < chars.len() {
        let c = chars[i];
        if in_comment {
            if c == '*' && i + 1 < chars.len() && chars[i + 1] == '/' {
                in_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if let Some(q) = quote {
            if c == '\\' && i + 1 < chars.len() {
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            in_comment = true;
            i += 2;
            continue;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
            i += 1;
            continue;
        }

        let inside_decl = block_is_at_group.last().copied().map(|g| !g).unwrap_or(false);

        if c == '{' {
            let header: String = chars[selector_start..i].iter().collect();
            let trimmed = header.trim_start();
            let is_at_group = trimmed.starts_with("@media")
                || trimmed.starts_with("@supports")
                || trimmed.starts_with("@layer")
                || trimmed.starts_with("@container")
                || trimmed.starts_with("@scope")
                || trimmed.starts_with("@document");
            if !inside_decl && !trimmed.starts_with('@') {
                out.push_str(&augment_selector_list(&header));
            } else {
                out.push_str(&header);
            }
            out.push('{');
            block_is_at_group.push(is_at_group);
            brace_depth += 1;
            i += 1;
            selector_start = i;
            continue;
        }
        if c == '}' {
            let seg: String = chars[selector_start..i].iter().collect();
            out.push_str(&seg);
            out.push('}');
            if brace_depth > 0 {
                brace_depth -= 1;
                block_is_at_group.pop();
            }
            i += 1;
            selector_start = i;
            continue;
        }
        if c == ';' && !inside_decl {
            let seg: String = chars[selector_start..=i].iter().collect();
            out.push_str(&seg);
            i += 1;
            selector_start = i;
            continue;
        }
        i += 1;
    }

    if selector_start < chars.len() {
        let rem: String = chars[selector_start..].iter().collect();
        out.push_str(&rem);
    }
    out
}

fn augment_selector_list(header: &str) -> String {
    if !PSEUDO_HOVER_RE.is_match(header) {
        return header.to_string();
    }
    let leading_ws_len = header.len() - header.trim_start().len();
    let trailing_ws_len = header.len() - header.trim_end().len();
    let leading = &header[..leading_ws_len];
    let trailing = if trailing_ws_len > 0 {
        &header[header.len() - trailing_ws_len..]
    } else {
        ""
    };
    let core = header.trim();

    // Idempotent: a mapped selector already in the list (a previous pass) is not added again.
    let existing: std::collections::HashSet<&str> = split_selectors(core).into_iter().map(|s| s.trim()).collect();
    let mut result = Vec::new();
    for sel in split_selectors(core) {
        let s = sel.trim();
        if s.is_empty() {
            continue;
        }
        result.push(s.to_string());
        if PSEUDO_HOVER_RE.is_match(s) && !s.contains(".dc-hover") && !s.contains(".dc-focus") && !s.contains(".dc-active") {
            let mapped = PSEUDO_HOVER_RE.replace_all(s, |cap: &regex::Captures<'_>| match &cap[1] {
                "hover" => ".dc-hover".to_string(),
                "focus" => ".dc-focus".to_string(),
                "focus-visible" => ".dc-focus-visible".to_string(),
                "active" => ".dc-active".to_string(),
                _ => cap[0].to_string(),
            });
            let mapped_s = mapped.into_owned();
            if mapped_s != s && !existing.contains(mapped_s.as_str()) && !result.contains(&mapped_s) {
                result.push(mapped_s);
            }
            if s.contains(":focus-visible") {
                let focus_fallback = s.replace(":focus-visible", ".dc-focus");
                if focus_fallback != s && !existing.contains(focus_fallback.as_str()) && !result.contains(&focus_fallback) {
                    result.push(focus_fallback);
                }
            }
        }
    }

    format!("{leading}{}{trailing}", result.join(", "))
}

fn split_selectors(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            ',' if paren == 0 && bracket == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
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
