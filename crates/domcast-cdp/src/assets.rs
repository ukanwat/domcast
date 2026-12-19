use base64::Engine;
use domcast_format::{
    ASSET_URL_PREFIX, DcastArchive, DomNode, EventPayload, FrameSnapshot, Namespace,
    extract_css_urls, is_external_http_url,
};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use url::Url;

static CSS_URL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)url\(\s*['"]?([^'")]+?)['"]?\s*\)"#).unwrap());
static CSS_IMPORT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)@import\s+(?:url\(\s*['"]?([^'")]+?)['"]?\s*\)|['"]([^'"]+)['"])\s*([^;]*);"#)
        .unwrap()
});

/// Makes every `url(...)` and `@import` in `css` absolute against `base` (the stylesheet's own
/// URL), so later rewriting does not depend on where the text ends up in the document.
pub fn absolutize_css_urls(css: &str, base: &str) -> String {
    if Url::parse(base).is_err() {
        return css.to_string();
    }
    let imports = CSS_IMPORT_RE.replace_all(css, |caps: &regex::Captures<'_>| {
        let raw = caps.get(1).or_else(|| caps.get(2)).map(|m| m.as_str()).unwrap_or("");
        let media = caps.get(3).map(|m| m.as_str().trim()).unwrap_or("");
        match resolve_url(raw, base) {
            Some(abs) if media.is_empty() => format!("@import url(\"{abs}\");"),
            Some(abs) => format!("@import url(\"{abs}\") {media};"),
            None => caps[0].to_string(),
        }
    });
    CSS_URL_RE
        .replace_all(&imports, |caps: &regex::Captures<'_>| {
            let raw = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
            match resolve_url(raw, base) {
                Some(abs) if abs != raw => format!("url(\"{abs}\")"),
                _ => caps[0].to_string(),
            }
        })
        .into_owned()
}

/// Resolves a potentially relative URL against a base URL.
pub fn resolve_url(raw: &str, base: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('#')
        || trimmed.starts_with("data:")
        || trimmed.starts_with("blob:")
        || trimmed.starts_with("dcast:")
        || trimmed.starts_with("javascript:")
        || trimmed.starts_with("vbscript:")
        || trimmed.starts_with("about:")
    {
        return None;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return Some(trimmed.to_string());
    }
    let base_url = Url::parse(base).ok()?;
    let joined = base_url.join(trimmed).ok()?;
    if joined.scheme() == "http" || joined.scheme() == "https" {
        Some(joined.to_string())
    } else {
        None
    }
}

/// Decodes a `data:[<mime>][;base64],<data>` URI into `(mime, bytes)`.
pub fn decode_data_url(data_url: &str) -> Option<(String, Vec<u8>)> {
    let rest = data_url.strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    let is_base64 = meta.ends_with(";base64");
    let mime_raw = if is_base64 {
        meta.trim_end_matches(";base64")
    } else {
        meta
    };
    let mime = if mime_raw.trim().is_empty() {
        "application/octet-stream".to_string()
    } else {
        mime_raw.trim().to_string()
    };
    let bytes = if is_base64 {
        base64::engine::general_purpose::STANDARD
            .decode(payload.trim())
            .ok()?
    } else {
        percent_decode(payload).into_bytes()
    };
    Some((mime, bytes))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h1), Some(h2)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((h1 << 4) | h2);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Infers a clean MIME type from response headers, URL extension, or magic bytes.
pub fn infer_mime(url: &str, declared: Option<&str>, bytes: &[u8]) -> String {
    if let Some(m) = declared {
        let base = m.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        if !base.is_empty() && base != "application/octet-stream" {
            return base;
        }
    }
    let path_lower = url
        .split('?')
        .next()
        .unwrap_or(url)
        .split('#')
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    if path_lower.ends_with(".woff2") {
        return "font/woff2".into();
    }
    if path_lower.ends_with(".woff") {
        return "font/woff".into();
    }
    if path_lower.ends_with(".ttf") {
        return "font/ttf".into();
    }
    if path_lower.ends_with(".otf") {
        return "font/otf".into();
    }
    if path_lower.ends_with(".webp") {
        return "image/webp".into();
    }
    if path_lower.ends_with(".png") {
        return "image/png".into();
    }
    if path_lower.ends_with(".jpg") || path_lower.ends_with(".jpeg") {
        return "image/jpeg".into();
    }
    if path_lower.ends_with(".svg") {
        return "image/svg+xml".into();
    }
    if path_lower.ends_with(".gif") {
        return "image/gif".into();
    }
    if path_lower.ends_with(".ico") {
        return "image/x-icon".into();
    }
    if path_lower.ends_with(".css") {
        return "text/css".into();
    }
    if path_lower.ends_with(".avif") {
        return "image/avif".into();
    }
    if path_lower.ends_with(".mp4") {
        return "video/mp4".into();
    }
    if path_lower.ends_with(".webm") {
        return "video/webm".into();
    }
    if path_lower.ends_with(".ogg") || path_lower.ends_with(".opus") {
        return "audio/ogg".into();
    }

    // Magic bytes sniffing fallback
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png".into();
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg".into();
    }
    if bytes.starts_with(b"RIFF") && bytes.len() >= 12 && &bytes[8..12] == b"WEBP" {
        return "image/webp".into();
    }
    if bytes.starts_with(b"wOF2") {
        return "font/woff2".into();
    }
    if bytes.starts_with(b"wOFF") {
        return "font/woff".into();
    }
    if bytes.starts_with(b"GIF8") {
        return "image/gif".into();
    }
    if bytes.starts_with(b"<svg") || bytes.starts_with(b"<?xml") {
        return "image/svg+xml".into();
    }

    "application/octet-stream".into()
}

/// Collects every external `http(s)://` subresource URL referenced across the archive.
pub fn collect_external_subresource_urls(archive: &DcastArchive) -> HashSet<String> {
    let mut urls = HashSet::new();
    for ev in &archive.doc.events {
        match &ev.payload {
            EventPayload::Kf(kf) => {
                let base = kf.frame.url.as_str();
                collect_frame_urls(&kf.frame, base, &mut urls);
            }
            EventPayload::Mut(m) => {
                let base = archive.doc.meta.url.as_str();
                for add in &m.add {
                    collect_node_urls(&add.n, base, &mut urls);
                }
                for (_, name, val) in &m.attr {
                    if let Some(v) = val {
                        let lower = name.to_ascii_lowercase();
                        if lower == "style" {
                            collect_css_urls(v, base, &mut urls);
                        } else if matches!(lower.as_str(), "src" | "poster" | "xlink:href") {
                            if let Some(abs) = resolve_url(v, base) {
                                urls.insert(abs);
                            }
                        } else if lower == "srcset" {
                            for part in v.split(',') {
                                if let Some(u) = part.split_whitespace().next()
                                    && let Some(abs) = resolve_url(u, base)
                                {
                                    urls.insert(abs);
                                }
                            }
                        }
                    }
                }
            }
            EventPayload::Css(c) => {
                let base = archive.doc.meta.url.as_str();
                if let Some(css) = &c.css {
                    collect_css_urls(css, base, &mut urls);
                }
                if let Some(rule) = &c.rule {
                    collect_css_urls(rule, base, &mut urls);
                }
            }
            _ => {}
        }
    }
    urls
}

fn collect_frame_urls(frame: &FrameSnapshot, base: &str, out: &mut HashSet<String>) {
    for sheet in &frame.sheets {
        collect_css_urls(&sheet.css, base, out);
    }
    collect_node_urls(&frame.tree, base, out);
}

fn collect_css_urls(css: &str, base: &str, out: &mut HashSet<String>) {
    for u in extract_css_urls(css) {
        if let Some(abs) = resolve_url(&u, base) {
            out.insert(abs);
        }
    }
    for cap in CSS_IMPORT_RE.captures_iter(css) {
        let raw = cap
            .get(1)
            .or_else(|| cap.get(2))
            .map(|m| m.as_str())
            .unwrap_or("");
        if let Some(abs) = resolve_url(raw, base) {
            out.insert(abs);
        }
    }
}

fn collect_node_urls(node: &DomNode, base: &str, out: &mut HashSet<String>) {
    match node {
        DomNode::Element {
            tag,
            attrs,
            children,
            ns,
            ..
        } => {
            let lower_tag = tag.to_ascii_lowercase();
            for (k, v) in attrs {
                let lk = k.to_ascii_lowercase();
                if lk == "style" {
                    collect_css_urls(v, base, out);
                } else if is_subresource_attr(&lower_tag, &lk, attrs, *ns) {
                    if lk == "srcset" {
                        for part in v.split(',') {
                            if let Some(u) = part.split_whitespace().next()
                                && let Some(abs) = resolve_url(u, base)
                            {
                                out.insert(abs);
                            }
                        }
                    } else if let Some(abs) = resolve_url(v, base) {
                        out.insert(abs);
                    }
                }
            }
            if lower_tag == "style" {
                for c in children {
                    if let DomNode::Text { text, .. } = c {
                        collect_css_urls(text, base, out);
                    }
                }
            }
            for c in children {
                collect_node_urls(c, base, out);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                collect_node_urls(c, base, out);
            }
        }
        DomNode::Frame { frame, .. } => {
            collect_frame_urls(frame, &frame.url, out);
        }
        _ => {}
    }
}

fn is_subresource_attr(
    lower_tag: &str,
    lower_attr: &str,
    attrs: &std::collections::BTreeMap<String, String>,
    ns: Option<Namespace>,
) -> bool {
    match lower_tag {
        "img" | "source" => matches!(lower_attr, "src" | "srcset"),
        "video" => matches!(lower_attr, "src" | "poster"),
        "audio" => lower_attr == "src",
        "link" => {
            if lower_attr != "href" {
                return false;
            }
            attrs
                .iter()
                .find(|(ak, _)| ak.eq_ignore_ascii_case("rel"))
                .map(|(_, rel)| {
                    rel.split_whitespace().any(|tok| {
                        tok.eq_ignore_ascii_case("stylesheet")
                            || tok.eq_ignore_ascii_case("icon")
                            || tok.eq_ignore_ascii_case("preload")
                    })
                })
                .unwrap_or(false)
        }
        "image" | "use" => {
            (ns == Some(Namespace::Svg) || lower_tag == "image" || lower_tag == "use")
                && matches!(lower_attr, "href" | "xlink:href")
        }
        _ => false,
    }
}

/// Rewrites every known URL (`url_to_hash`) to `dcast://a/<hash>` and neutralizes any
/// remaining unreachable external `http(s)://` subresource URLs so the zero-external-URL
/// structural invariant always holds.
pub fn rewrite_archive_assets(
    archive: &mut DcastArchive,
    url_to_hash: &HashMap<String, String>,
    css_texts_by_url: &HashMap<String, String>,
) {
    let default_base = archive.doc.meta.url.clone();
    let mut visited_imports = HashSet::new();
    let mut style_text_ids = HashSet::new();
    for ev in &archive.doc.events {
        match &ev.payload {
            EventPayload::Kf(kf) => collect_style_text_ids(&kf.frame.tree, false, &mut style_text_ids),
            EventPayload::Mut(m) => {
                for add in &m.add {
                    collect_style_text_ids(&add.n, false, &mut style_text_ids);
                }
            }
            _ => {}
        }
    }

    for ev in &mut archive.doc.events {
        match &mut ev.payload {
            EventPayload::Kf(kf) => {
                let base = kf.frame.url.clone();
                rewrite_frame(
                    &mut kf.frame,
                    &base,
                    url_to_hash,
                    css_texts_by_url,
                    &mut visited_imports,
                );
            }
            EventPayload::Mut(m) => {
                for (id, text) in &mut m.txt {
                    if style_text_ids.contains(id) {
                        visited_imports.clear();
                        *text = rewrite_css(
                            text,
                            &default_base,
                            url_to_hash,
                            css_texts_by_url,
                            &mut visited_imports,
                        );
                    }
                }
                for add in &mut m.add {
                    rewrite_node(
                        &mut add.n,
                        &default_base,
                        url_to_hash,
                        css_texts_by_url,
                        &mut visited_imports,
                    );
                }
                for (_, name, val) in &mut m.attr {
                    if let Some(v) = val {
                        let lk = name.to_ascii_lowercase();
                        if lk == "style" {
                            *v = rewrite_css(
                                v,
                                &default_base,
                                url_to_hash,
                                css_texts_by_url,
                                &mut visited_imports,
                            );
                        } else if lk == "srcset" {
                            *v = rewrite_srcset(v, &default_base, url_to_hash);
                        } else if matches!(lk.as_str(), "src" | "poster" | "xlink:href") {
                            *v = rewrite_single_url(v, &default_base, url_to_hash);
                        }
                    }
                }
            }
            EventPayload::Css(c) => {
                if let Some(css) = &mut c.css {
                    *css = rewrite_css(
                        css,
                        &default_base,
                        url_to_hash,
                        css_texts_by_url,
                        &mut visited_imports,
                    );
                }
                if let Some(rule) = &mut c.rule {
                    *rule = rewrite_css(
                        rule,
                        &default_base,
                        url_to_hash,
                        css_texts_by_url,
                        &mut visited_imports,
                    );
                }
            }
            EventPayload::Can(can) => {
                if let Some(hash) = url_to_hash.get(&can.asset) {
                    can.asset = hash.clone();
                } else if let Some(hash) = can.asset.strip_prefix(ASSET_URL_PREFIX) {
                    can.asset = hash.to_string();
                }
            }
            EventPayload::Tile(tile) => {
                if let Some(hash) = tile.a.as_ref().and_then(|a| url_to_hash.get(a)) {
                    tile.a = Some(hash.clone());
                }
            }
            _ => {}
        }
    }
}

/// Ids of text nodes whose parent is a `<style>` element (their text is CSS).
fn collect_style_text_ids(node: &DomNode, in_style: bool, out: &mut HashSet<u32>) {
    match node {
        DomNode::Text { id, .. } if in_style => {
            out.insert(*id);
        }
        DomNode::Element { tag, children, .. } => {
            let is_style = tag.eq_ignore_ascii_case("style");
            for c in children {
                collect_style_text_ids(c, is_style, out);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                collect_style_text_ids(c, false, out);
            }
        }
        DomNode::Frame { frame, .. } => collect_style_text_ids(&frame.tree, false, out),
        _ => {}
    }
}

fn rewrite_frame(
    frame: &mut FrameSnapshot,
    base: &str,
    url_to_hash: &HashMap<String, String>,
    css_texts_by_url: &HashMap<String, String>,
    visited_imports: &mut HashSet<String>,
) {
    for sheet in &mut frame.sheets {
        visited_imports.clear();
        sheet.css = rewrite_css(&sheet.css, base, url_to_hash, css_texts_by_url, visited_imports);
    }
    rewrite_node(&mut frame.tree, base, url_to_hash, css_texts_by_url, visited_imports);
}

fn rewrite_node(
    node: &mut DomNode,
    base: &str,
    url_to_hash: &HashMap<String, String>,
    css_texts_by_url: &HashMap<String, String>,
    visited_imports: &mut HashSet<String>,
) {
    match node {
        DomNode::Element {
            tag,
            attrs,
            children,
            ns,
            ..
        } => {
            let lower_tag = tag.to_ascii_lowercase();
            // Snapshot attrs for link rel lookup
            let attrs_clone = attrs.clone();
            for (k, v) in attrs.iter_mut() {
                let lk = k.to_ascii_lowercase();
                if lk == "style" {
                    *v = rewrite_css(v, base, url_to_hash, css_texts_by_url, visited_imports);
                } else if is_subresource_attr(&lower_tag, &lk, &attrs_clone, *ns) {
                    if lk == "srcset" {
                        *v = rewrite_srcset(v, base, url_to_hash);
                    } else if lower_tag == "link" {
                        // Stylesheets are already captured inline in `frame.sheets`; neutralize external link href
                        if let Some(hash) = lookup_url_hash(v, base, url_to_hash) {
                            *v = DcastArchive::asset_url(hash);
                        } else if is_external_http_url(v) {
                            v.clear();
                        }
                    } else {
                        *v = rewrite_single_url(v, base, url_to_hash);
                    }
                }
            }
            // Drop emptied subresource `<link>` hrefs so invariant checks stay clean
            if lower_tag == "link"
                && let Some(h) = attrs.get("href")
                && h.is_empty()
            {
                attrs.remove("href");
            }
            if lower_tag == "style" {
                for c in children.iter_mut() {
                    if let DomNode::Text { text, .. } = c {
                        *text = rewrite_css(
                            text,
                            base,
                            url_to_hash,
                            css_texts_by_url,
                            visited_imports,
                        );
                    }
                }
            }
            for c in children.iter_mut() {
                rewrite_node(c, base, url_to_hash, css_texts_by_url, visited_imports);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children.iter_mut() {
                rewrite_node(c, base, url_to_hash, css_texts_by_url, visited_imports);
            }
        }
        DomNode::Frame { frame, .. } => {
            let child_base = frame.url.clone();
            rewrite_frame(frame, &child_base, url_to_hash, css_texts_by_url, visited_imports);
        }
        _ => {}
    }
}

fn rewrite_srcset(srcset: &str, base: &str, url_to_hash: &HashMap<String, String>) -> String {
    let mut parts_out = Vec::new();
    for part in srcset.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut iter = trimmed.split_whitespace();
        let Some(url_part) = iter.next() else {
            continue;
        };
        let descriptor: Vec<&str> = iter.collect();
        let rewritten = rewrite_single_url(url_part, base, url_to_hash);
        if rewritten.is_empty() {
            continue;
        }
        if descriptor.is_empty() {
            parts_out.push(rewritten);
        } else {
            parts_out.push(format!("{rewritten} {}", descriptor.join(" ")));
        }
    }
    parts_out.join(", ")
}

fn rewrite_single_url(raw: &str, base: &str, url_to_hash: &HashMap<String, String>) -> String {
    if let Some(hash) = lookup_url_hash(raw, base, url_to_hash) {
        return DcastArchive::asset_url(hash);
    }
    if is_external_http_url(raw) {
        // Never leave unresolved external http(s) subresource URLs behind.
        return String::new();
    }
    raw.to_string()
}

pub fn rewrite_css(
    css: &str,
    base: &str,
    url_to_hash: &HashMap<String, String>,
    css_texts_by_url: &HashMap<String, String>,
    visited_imports: &mut HashSet<String>,
) -> String {
    // 1. Inline @import rules when we have the imported stylesheet text.
    let inlined = CSS_IMPORT_RE.replace_all(css, |caps: &regex::Captures<'_>| {
        let raw = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|m| m.as_str())
            .unwrap_or("");
        let media = caps.get(3).map(|m| m.as_str().trim()).unwrap_or("");
        let abs = resolve_url(raw, base).unwrap_or_else(|| raw.to_string());
        if visited_imports.contains(&abs) {
            return String::new();
        }
        if let Some(imported_css) = css_texts_by_url.get(&abs) {
            visited_imports.insert(abs.clone());
            let rewritten = rewrite_css(
                imported_css,
                &abs,
                url_to_hash,
                css_texts_by_url,
                visited_imports,
            );
            if media.is_empty() {
                rewritten
            } else {
                format!("@media {media} {{\n{rewritten}\n}}")
            }
        } else {
            // Strip unreachable external @import so zero external URLs remain.
            if is_external_http_url(&abs) {
                String::new()
            } else {
                caps[0].to_string()
            }
        }
    });

    // 2. Rewrite url(...) references to dcast://a/<hash>.
    CSS_URL_RE
        .replace_all(&inlined, |caps: &regex::Captures<'_>| {
            let raw = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
            if raw.is_empty()
                || raw.starts_with('#')
                || raw.starts_with("data:")
                || raw.starts_with("blob:")
                || raw.starts_with(ASSET_URL_PREFIX)
            {
                return caps[0].to_string();
            }
            if let Some(hash) = lookup_url_hash(raw, base, url_to_hash) {
                return format!("url(\"{}\")", DcastArchive::asset_url(hash));
            }
            if let Some(abs) = resolve_url(raw, base)
                && is_external_http_url(&abs)
            {
                return "url(\"data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7\")".to_string();
            }
            caps[0].to_string()
        })
        .into_owned()
}

fn lookup_url_hash<'a>(
    raw: &str,
    base: &str,
    url_to_hash: &'a HashMap<String, String>,
) -> Option<&'a String> {
    if let Some(h) = url_to_hash.get(raw) {
        return Some(h);
    }
    if let Some(abs) = resolve_url(raw, base)
        && let Some(h) = url_to_hash.get(&abs)
    {
        return Some(h);
    }
    // Try fragment-stripped URL (for SVG sprite refs like sprite.svg#icon).
    if let Some((no_frag, _)) = raw.split_once('#') {
        if let Some(h) = url_to_hash.get(no_frag) {
            return Some(h);
        }
        if let Some(abs) = resolve_url(no_frag, base)
            && let Some(h) = url_to_hash.get(&abs)
        {
            return Some(h);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_css_urls_and_imports() {
        let mut url_to_hash = HashMap::new();
        url_to_hash.insert(
            "https://cdn.example.com/fonts/inter.woff2".to_string(),
            "0123456789abcdef".to_string(),
        );
        let mut css_by_url = HashMap::new();
        css_by_url.insert(
            "https://example.com/styles/base.css".to_string(),
            "@font-face { src: url('https://cdn.example.com/fonts/inter.woff2'); }".to_string(),
        );

        let input = "@import url('/styles/base.css');\nbody { color: #111; }";
        let mut visited = HashSet::new();
        let out = rewrite_css(
            input,
            "https://example.com/app/",
            &url_to_hash,
            &css_by_url,
            &mut visited,
        );
        assert!(out.contains("dcast://a/0123456789abcdef"));
        assert!(!out.contains("cdn.example.com"));
        assert!(!out.contains("@import"));
    }

    #[test]
    fn absolutizes_sheet_relative_urls() {
        let out = absolutize_css_urls(
            "@import 'base.css' screen; .a{background:url(img/a.png)} .b{background:url(data:image/png;base64,AA)}",
            "https://cdn.test/css/site.css",
        );
        assert!(out.contains(r#"@import url("https://cdn.test/css/base.css") screen;"#), "{out}");
        assert!(out.contains(r#"url("https://cdn.test/css/img/a.png")"#), "{out}");
        assert!(out.contains("url(data:image/png;base64,AA)"), "{out}");
    }

    #[test]
    fn decodes_data_url_base64() {
        let (mime, bytes) = decode_data_url("data:text/plain;base64,SGVsbG8=").unwrap();
        assert_eq!(mime, "text/plain");
        assert_eq!(bytes, b"Hello");
    }
}
