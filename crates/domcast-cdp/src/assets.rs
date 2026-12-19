use base64::Engine;
use domcast_format::{
    ASSET_URL_PREFIX, DcastArchive, DomNode, ElementIndex, EventPayload, FrameSnapshot, SrcsetCandidate,
    UrlAttr, format_srcset, is_external_http_url, is_self_contained_url, parse_srcset,
    subresource_attr,
};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use url::Url;

static CSS_IMPORT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)@import\s+(?:url\(\s*['"]?([^'")]+?)['"]?\s*\)|['"]([^'"]+)['"])\s*([^;]*);"#)
        .unwrap()
});

/// Makes every URL in `css` (see [`domcast_format::css_urls`]) absolute against `base` (the
/// stylesheet's own URL), so later rewriting does not depend on where the text ends up.
pub fn absolutize_css_urls(css: &str, base: &str) -> String {
    if Url::parse(base).is_err() {
        return css.to_string();
    }
    domcast_format::map_css_urls(css, |raw| {
        let raw = raw.trim();
        Some(if is_self_contained_url(raw) { raw.to_string() } else { resolve_url(raw, base).unwrap_or_else(|| raw.to_string()) })
    })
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
                            // One srcset parser everywhere: a URL may hold commas (`w_300,h_200`).
                            urls.extend(parse_srcset(v).into_iter().filter_map(|c| resolve_url(&c.url, base)));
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
    out.extend(domcast_format::css_urls(css).iter().filter_map(|u| resolve_url(u.url.trim(), base)));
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
                } else {
                    let urls: Vec<String> = match subresource_attr(&lower_tag, &lk, *ns) {
                        UrlAttr::None => Vec::new(),
                        UrlAttr::Single => vec![v.clone()],
                        UrlAttr::Srcset => parse_srcset(v).into_iter().map(|c| c.url).collect(),
                    };
                    out.extend(urls.iter().filter_map(|u| resolve_url(u, base)));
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

/// Rewrites every subresource URL to the packed asset Chrome loaded (`dcast://a/<hash>`);
/// a subresource URL with no packed asset is removed (the one rule of
/// [`domcast_format::urls`]), so a replay never requests anything.
pub fn rewrite_archive_assets(
    archive: &mut DcastArchive,
    url_to_hash: &HashMap<String, String>,
    css_texts_by_url: &HashMap<String, String>,
) {
    let default_base = archive.doc.meta.url.clone();
    let mut visited_imports = HashSet::new();
    let mut style_text_ids = HashSet::new();
    let mut elements = ElementIndex::default();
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
        match &ev.payload {
            EventPayload::Kf(kf) => elements.add_tree(&kf.frame.tree),
            EventPayload::Mut(m) => m.add.iter().for_each(|a| elements.add_tree(&a.n)),
            _ => {}
        }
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
                for (id, name, val) in &mut m.attr {
                    let Some(v) = val else { continue };
                    if name.eq_ignore_ascii_case("style") {
                        *v = rewrite_css(v, &default_base, url_to_hash, css_texts_by_url, &mut visited_imports);
                    } else if elements.tag(*id).is_some_and(|t| domcast_format::inert_in_replay(t, &name.to_ascii_lowercase())) {
                        *val = None;
                    } else {
                        // An unpacked subresource URL becomes an attribute removal.
                        *val = rewrite_url_attr(elements.subresource_attr(*id, name), v, &default_base, url_to_hash);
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
            EventPayload::Aud(aud) => {
                if let Some(hash) = url_to_hash.get(&aud.a) {
                    aud.a = hash.clone();
                }
            }
            _ => {}
        }
    }
}

/// Ids of text nodes whose parent is a `<style>` element (their text is CSS).
pub fn collect_style_text_ids(node: &DomNode, in_style: bool, out: &mut HashSet<u32>) {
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

pub fn rewrite_frame(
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

pub fn rewrite_node(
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
            let mut gone = Vec::new();
            for (k, v) in attrs.iter_mut() {
                let lk = k.to_ascii_lowercase();
                if lk == "style" {
                    *v = rewrite_css(v, base, url_to_hash, css_texts_by_url, visited_imports);
                    continue;
                }
                if domcast_format::inert_in_replay(&lower_tag, &lk) {
                    gone.push(k.clone());
                    continue;
                }
                match rewrite_url_attr(subresource_attr(&lower_tag, &lk, *ns), v, base, url_to_hash) {
                    Some(new) => *v = new,
                    None => gone.push(k.clone()),
                }
            }
            for k in gone {
                attrs.remove(&k);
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

/// One subresource URL: the packed asset (keeping a `#fragment`, e.g. SVG sprites), a
/// self-contained URL as is, else `None`.
fn packed_url(raw: &str, base: &str, url_to_hash: &HashMap<String, String>) -> Option<String> {
    if is_self_contained_url(raw) {
        return Some(raw.to_string());
    }
    let hash = lookup_url_hash(raw, base, url_to_hash)?;
    let frag = raw.split_once('#').map(|(_, f)| format!("#{f}")).unwrap_or_default();
    Some(format!("{}{frag}", DcastArchive::asset_url(hash)))
}

/// The value an attribute keeps under the URL rule; `None` = remove the attribute.
pub fn rewrite_url_attr(kind: UrlAttr, v: &str, base: &str, url_to_hash: &HashMap<String, String>) -> Option<String> {
    match kind {
        UrlAttr::None => Some(v.to_string()),
        UrlAttr::Single => packed_url(v, base, url_to_hash),
        UrlAttr::Srcset => {
            let kept: Vec<SrcsetCandidate> = parse_srcset(v)
                .into_iter()
                .filter_map(|c| Some(SrcsetCandidate { url: packed_url(&c.url, base, url_to_hash)?, descriptor: c.descriptor }))
                .collect();
            (!kept.is_empty()).then(|| format_srcset(&kept))
        }
    }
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

    // 2. Every URL token: the packed asset, a self-contained URL, or nothing (the one rule).
    let mapped = domcast_format::map_css_urls(&inlined, |raw| packed_url(raw.trim(), base, url_to_hash));
    // 3. A font face whose sources the browser never loaded rendered nothing: drop it.
    domcast_format::drop_dead_font_faces(&mapped)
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
        // The import string is absolutized in place (the inliner accepts both forms).
        assert!(out.contains(r#"@import "https://cdn.test/css/base.css" screen;"#), "{out}");
        assert!(out.contains(r#"url("https://cdn.test/css/img/a.png")"#), "{out}");
        assert!(out.contains("url(data:image/png;base64,AA)"), "{out}");
    }

    /// A `srcset` set by a mutation is parsed like any other: a URL with commas in it
    /// (Cloudinary-style `w_300,h_200`) is one URL, not two (REVIEW-V1 m4).
    #[test]
    fn mutated_srcset_urls_keep_their_commas() {
        let doc: domcast_format::DcastDocument = serde_json::from_value(serde_json::json!({
            "v": 1,
            "meta": { "createdAt": "2026-12-21T00:00:00Z", "generator": "t", "title": "t", "url": "https://e.test/",
                "viewport": { "w": 800, "h": 600, "dpr": 1 }, "colorScheme": "light", "durationMs": 1000,
                "pages": [{ "t": 0, "url": "https://e.test/", "title": "t", "epoch": 0 }] },
            "assets": {},
            "events": [[500, "mut", { "epoch": 0, "attr": [[5, "srcset", "https://res.test/image/upload/w_300,h_200/x.jpg 1x, /y.jpg 2x"]] }]]
        }))
        .unwrap();
        let urls = collect_external_subresource_urls(&DcastArchive::new(doc));
        let mut got: Vec<&str> = urls.iter().map(String::as_str).collect();
        got.sort();
        assert_eq!(got, ["https://e.test/y.jpg", "https://res.test/image/upload/w_300,h_200/x.jpg"]);
    }

    #[test]
    fn decodes_data_url_base64() {
        let (mime, bytes) = decode_data_url("data:text/plain;base64,SGVsbG8=").unwrap();
        assert_eq!(mime, "text/plain");
        assert_eq!(bytes, b"Hello");
    }
}
