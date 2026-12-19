//! Freeze one moment of a recording as a standalone, offline, script-free HTML document.
//!
//! The page is the recorded DOM itself (not a player): text is selectable, find-in-page works
//! and the file opens anywhere. It carries the replay guarantees of `SCHEMA.md` §5: the
//! sanitizer runs first, every asset is inlined as a `data:` URL, no remote subresource URL
//! remains, iframes are `sandbox="allow-same-origin"`, and a CSP meta (`default-src 'none'`)
//! blocks scripts and network for anything that slipped through.
//!
//! What it reproduces from the state at `t`: DOM, stylesheets (document, adopted, shadow), form
//! state, hover/focus/active classes, canvas bitmaps, open dialogs/popovers, iframe documents
//! (`srcdoc`), shadow roots (declarative `<template shadowrootmode>`), the document scroll
//! position (CSS `scroll-initial-target`, no script) and the recorded color scheme, resolved in
//! the CSS (`prefers-color-scheme` queries and `color-scheme: light dark`) so the page looks the
//! same whatever the viewer's OS preference. What it cannot reproduce statically is listed in
//! [`FreezeReport::approximations`].

use crate::ops::{OpResult, state_at};
use crate::sanitize::{SanitizeStats, has_forbidden_uri, sanitize_frame};
use crate::schema::{
    ASSET_URL_PREFIX, ColorScheme, DcastDocument, DomNode, EventPayload, FrameSnapshot,
    InputState, Namespace, StyleSheetRecord, TopLayerKind,
};
use crate::state::VirtualDom;
use base64::Engine;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

/// CSP of a frozen page: the player's replay CSP minus `blob:` (a frozen page has no blobs).
pub const FREEZE_CSP: &str = "default-src 'none'; style-src 'unsafe-inline' data:; img-src data:; font-src data:; media-src data:;";

/// Id of the element whose `scroll-initial-target` restores the document scroll position.
pub const SCROLL_MARKER_ID: &str = "dcast-scroll";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FreezeOpts {
    /// Timestamp to freeze; `None` = the final state.
    pub at: Option<u64>,
    /// Experimental: lay the page out for this viewport width/height instead of the recorded one.
    pub viewport: Option<(u32, u32)>,
    /// Experimental: resolve the page's color-scheme CSS for this scheme instead of the recorded one.
    pub color_scheme: Option<ColorScheme>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FreezeReport {
    pub t_ms: u64,
    pub url: String,
    pub title: String,
    /// Viewport the page is laid out for (`[w, h]`); open it at this size to match the player.
    pub viewport: [u32; 2],
    pub color_scheme: ColorScheme,
    /// Document scroll position restored on open.
    pub scroll: [f64; 2],
    pub assets_inlined: usize,
    pub bytes: usize,
    /// True when `viewport` or `color_scheme` differ from the recording (experimental).
    pub retargeted: bool,
    /// What the static page shows differently from the player at `t`, if anything.
    pub approximations: Vec<String>,
}

/// Freezes the state of `doc` at `opts.at` into one HTML document. `assets` are the archive's
/// asset bytes by hash. Pure: no file or network access.
pub fn freeze_html(
    doc: &DcastDocument,
    assets: &HashMap<String, Vec<u8>>,
    opts: &FreezeOpts,
) -> OpResult<(String, FreezeReport)> {
    let (t_ms, dom) = state_at(doc, opts.at)?;
    let mut frame = dom.to_frame_snapshot();
    frame.scrollbar = last_keyframe(doc, t_ms).and_then(|f| f.scrollbar);
    let mut stats = SanitizeStats::default();
    sanitize_frame(&mut frame, &mut stats);

    let scheme = opts.color_scheme.unwrap_or(dom.color_scheme);
    let (vw, vh) = opts.viewport.unwrap_or((dom.vp.w, dom.vp.h));
    let mut ctx = Ctx {
        doc,
        assets,
        dom: &dom,
        scheme,
        inlined: BTreeSet::new(),
        notes: BTreeSet::new(),
        hover: BTreeSet::new(),
        focus: None,
        active: None,
    };
    if let Some(c) = &dom.cursor {
        ctx.hover = c.hover.iter().copied().collect();
        ctx.focus = c.focus;
        ctx.active = if c.down { c.target_id } else { None };
    }
    let nested_scrolls = dom
        .scroll_map
        .iter()
        .filter(|(id, (x, y))| **id != 0 && (*x != 0.0 || *y != 0.0) && dom.nodes.contains_key(id))
        .count();
    if nested_scrolls > 0 {
        ctx.notes.insert(format!(
            "{nested_scrolls} scrolled element(s) open at scroll 0: only the document scroll position can be restored without script"
        ));
    }
    if doc.events.iter().any(|e| e.t <= t_ms && matches!(e.payload, EventPayload::Sel(_))) {
        ctx.notes.insert("text selection is not restored".into());
    }

    let html = ctx.document(&frame, &dom.inputs, Some((vw, vh)), true);
    let retargeted = opts.viewport.is_some_and(|v| v != (dom.vp.w, dom.vp.h))
        || opts.color_scheme.is_some_and(|s| s != dom.color_scheme);
    if retargeted {
        ctx.notes.insert(
            "experimental retarget: layout reflows for the new viewport/theme; the recorded scroll position is kept as-is".into(),
        );
    }
    let report = FreezeReport {
        t_ms,
        url: dom.url.clone(),
        title: dom.title.clone(),
        viewport: [vw, vh],
        color_scheme: scheme,
        scroll: dom.scroll,
        assets_inlined: ctx.inlined.len(),
        bytes: html.len(),
        retargeted,
        approximations: ctx.notes.into_iter().collect(),
    };
    Ok((html, report))
}

fn last_keyframe(doc: &DcastDocument, t_ms: u64) -> Option<&FrameSnapshot> {
    doc.events.iter().rev().find_map(|e| match &e.payload {
        EventPayload::Kf(kf) if e.t <= t_ms => Some(&kf.frame),
        _ => None,
    })
}

struct Ctx<'a> {
    doc: &'a DcastDocument,
    assets: &'a HashMap<String, Vec<u8>>,
    dom: &'a VirtualDom,
    scheme: ColorScheme,
    inlined: BTreeSet<String>,
    notes: BTreeSet<String>,
    hover: BTreeSet<u32>,
    focus: Option<u32>,
    active: Option<u32>,
}

/// Per-document state: the root page or one iframe document.
struct DocState<'a> {
    sheets: BTreeMap<u32, &'a StyleSheetRecord>,
    inputs: &'a BTreeMap<u32, InputState>,
    /// Root document only: node id -> top-layer kind, canvas bitmaps.
    root: bool,
}

impl<'a> Ctx<'a> {
    fn document(
        &mut self,
        frame: &FrameSnapshot,
        inputs: &BTreeMap<u32, InputState>,
        viewport: Option<(u32, u32)>,
        root: bool,
    ) -> String {
        let st = DocState {
            sheets: frame.sheets.iter().map(|s| (s.id, s)).collect(),
            inputs,
            root,
        };

        // Like the player's head: CSP first, the base style, then the recorded
        // non-adopted sheets in order; the tree's own head content follows.
        let mut head = String::new();
        head.push_str("<meta charset=\"utf-8\">");
        head.push_str(&format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{FREEZE_CSP}\">"));
        if let Some((w, _)) = viewport {
            head.push_str(&format!("<meta name=\"viewport\" content=\"width={w}\">"));
        }
        // The color scheme is the viewer preference the page was recorded under; it is resolved
        // in the page's own CSS (see `css`), so the page's color-scheme declarations decide the
        // used scheme exactly as they did live (a page declaring none stays light).
        // The scrollbar gutter only as recorded: reserved when the layout had one, none when it
        // had none, the page's own default when the recording does not say (iframe documents).
        let mut base = String::new();
        match frame.scrollbar {
            Some(0) => base.push_str("html{scrollbar-width:none;}::-webkit-scrollbar{display:none;}"),
            Some(_) => base.push_str(":root{scrollbar-gutter:stable;}"),
            None => {}
        }
        // Top-layer state without script: an open modal is a fixed, centred, topmost box with
        // the UA's default backdrop tint; an open popover is shown in place of `:popover-open`.
        base.push_str("dialog[data-dc-modal]{position:fixed;inset:0;margin:auto;z-index:2147483647;max-width:calc(100% - 6px - 2em);max-height:calc(100% - 6px - 2em);overflow:auto;box-shadow:0 0 0 100vmax rgba(0,0,0,.1);}");
        base.push_str("[popover][data-dc-popover]{display:block;z-index:2147483647;}");
        head.push_str(&format!("<style data-dc-base>{base}</style>"));
        for s in &frame.sheets {
            if s.adopted == Some(true) || s.disabled == Some(true) {
                continue;
            }
            let media = s
                .media
                .as_ref()
                .filter(|m| !m.trim().is_empty())
                .map(|m| format!(" media=\"{}\"", esc_attr(&self.media(m))))
                .unwrap_or_default();
            head.push_str(&format!("<style data-dc-sheet=\"{}\"{media}>{}</style>", s.id, self.css(&s.css)));
        }

        let mut doctype = false;
        let mut html_attrs = String::new();
        let mut head_attrs = String::new();
        let mut body_attrs = String::new();
        let mut head_inner = String::new();
        let mut body_inner = String::new();
        let top = match &frame.tree {
            DomNode::Element { tag, children, .. } if tag == "#doc" => children.clone(),
            other => vec![other.clone()],
        };
        for node in &top {
            match node {
                DomNode::Doctype { .. } => doctype = true,
                DomNode::Element { tag, attrs, children, .. } if tag.eq_ignore_ascii_case("html") => {
                    html_attrs = self.attrs("html", node.id(), attrs, &st);
                    for c in children {
                        match c {
                            DomNode::Element { tag, attrs, children, .. } if tag.eq_ignore_ascii_case("head") => {
                                head_attrs = self.attrs("head", c.id(), attrs, &st);
                                for hc in children {
                                    if viewport.is_some() && is_meta_named(hc, "viewport") {
                                        continue;
                                    }
                                    self.node(hc, None, &st, &mut head_inner);
                                }
                            }
                            DomNode::Element { tag, attrs, children, .. } if tag.eq_ignore_ascii_case("body") => {
                                body_attrs = self.attrs("body", c.id(), attrs, &st);
                                for bc in children {
                                    self.node(bc, None, &st, &mut body_inner);
                                }
                            }
                            other => self.node(other, None, &st, &mut body_inner),
                        }
                    }
                }
                other => self.node(other, None, &st, &mut body_inner),
            }
        }

        // Document adoptedStyleSheets apply after every document sheet.
        for sid in &frame.adopted_sheets {
            if let Some(s) = st.sheets.get(sid) {
                head_inner.push_str(&format!("<style data-dc-adopted=\"{sid}\">{}</style>", self.css(&s.css)));
            }
        }

        let [sx, sy] = frame.scroll;
        if sx > 0.0 || sy > 0.0 {
            body_inner.push_str(&format!(
                "<div id=\"{SCROLL_MARKER_ID}\" aria-hidden=\"true\" style=\"position:absolute;left:{}px;top:{}px;width:1px;height:1px;visibility:hidden;pointer-events:none;scroll-initial-target:nearest\"></div>",
                num(sx),
                num(sy)
            ));
        }

        format!(
            "{}<html{html_attrs}><head{head_attrs}>{head}{head_inner}</head><body{body_attrs}>{body_inner}</body></html>\n",
            if doctype { "<!DOCTYPE html>" } else { "" }
        )
    }

    fn node(&mut self, node: &DomNode, parent_ns: Option<Namespace>, st: &DocState, out: &mut String) {
        match node {
            DomNode::Doctype { .. } | DomNode::Comment { .. } => {}
            DomNode::Text { text, .. } => out.push_str(&esc_text(text)),
            // Shadow roots and frames are written by their host element.
            DomNode::ShadowRoot { .. } | DomNode::Frame { .. } => {}
            DomNode::Element { id, tag, attrs, children, ns } => {
                let lower = tag.to_ascii_lowercase();
                let ns = ns.or(match lower.as_str() {
                    "svg" => Some(Namespace::Svg),
                    "math" => Some(Namespace::Math),
                    _ if lower == "foreignobject" => None,
                    _ => parent_ns,
                });
                let mut a = self.attrs(&lower, *id, attrs, st);

                if lower == "iframe" {
                    a.push_str(" sandbox=\"allow-same-origin\"");
                    if let Some(DomNode::Frame { frame, .. }) =
                        children.iter().find(|c| matches!(c, DomNode::Frame { .. }))
                    {
                        let frame_inputs: BTreeMap<u32, InputState> =
                            frame.inputs.iter().map(|i| (i.id, i.clone())).collect();
                        let inner = self.document(frame, &frame_inputs, None, false);
                        a.push_str(&format!(" srcdoc=\"{}\"", esc_attr(&inner)));
                    }
                }
                out.push('<');
                out.push_str(tag);
                out.push_str(&a);
                out.push('>');
                if is_void(&lower) && ns.is_none() {
                    return;
                }

                if let Some(DomNode::ShadowRoot { sheets, children: sc, .. }) =
                    children.iter().find(|c| matches!(c, DomNode::ShadowRoot { .. }))
                {
                    out.push_str("<template shadowrootmode=\"open\">");
                    for c in sc {
                        self.node(c, None, st, out);
                    }
                    for sid in sheets {
                        if let Some(s) = st.sheets.get(sid) {
                            out.push_str(&format!("<style data-dc-adopted=\"{sid}\">{}</style>", self.css(&s.css)));
                        }
                    }
                    out.push_str("</template>");
                }

                match lower.as_str() {
                    "style" => {
                        let css: String = children
                            .iter()
                            .filter_map(|c| match c {
                                DomNode::Text { text, .. } => Some(text.as_str()),
                                _ => None,
                            })
                            .collect();
                        out.push_str(&self.css(&css));
                    }
                    "textarea" => {
                        let recorded = st.inputs.get(id).and_then(|i| i.val.clone());
                        let text = recorded.unwrap_or_else(|| {
                            children
                                .iter()
                                .filter_map(|c| match c {
                                    DomNode::Text { text, .. } => Some(text.as_str()),
                                    _ => None,
                                })
                                .collect()
                        });
                        // A leading newline right after <textarea> is dropped by the parser.
                        if text.starts_with('\n') {
                            out.push('\n');
                        }
                        out.push_str(&esc_text(&text));
                    }
                    "select" => {
                        let selected = st.inputs.get(id).and_then(|i| i.sel);
                        let mut idx = 0usize;
                        for c in children {
                            self.select_child(c, selected, &mut idx, st, out);
                        }
                    }
                    "xmp" | "noembed" | "noframes" | "plaintext" | "iframe" => {
                        // Raw-text elements: their text is not markup and replay ignores it.
                    }
                    _ => {
                        for c in children {
                            self.node(c, ns, st, out);
                        }
                    }
                }
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
        }
    }

    /// `<option>`s of a `<select>` (directly or in `<optgroup>`s), marking the recorded
    /// `selectedIndex`.
    fn select_child(&mut self, node: &DomNode, selected: Option<usize>, idx: &mut usize, st: &DocState, out: &mut String) {
        match node {
            DomNode::Element { tag, attrs, children, id, .. } if tag.eq_ignore_ascii_case("option") => {
                let mut a = attrs.clone();
                if let Some(sel) = selected {
                    if *idx == sel {
                        a.insert("selected".into(), String::new());
                    } else {
                        a.remove("selected");
                    }
                }
                *idx += 1;
                let opt = DomNode::Element { id: *id, tag: tag.clone(), attrs: a, children: children.clone(), ns: None };
                self.node(&opt, None, st, out);
            }
            DomNode::Element { tag, attrs, children, id, .. } if tag.eq_ignore_ascii_case("optgroup") => {
                let a = self.attrs("optgroup", *id, attrs, st);
                out.push_str(&format!("<{tag}{a}>"));
                for c in children {
                    self.select_child(c, selected, idx, st, out);
                }
                out.push_str(&format!("</{tag}>"));
            }
            other => self.node(other, None, st, out),
        }
    }

    /// Serialized attributes of one element, with recorded state folded in: form state,
    /// hover/focus/active classes, top-layer markers and canvas bitmaps.
    fn attrs(&mut self, lower: &str, id: u32, attrs: &BTreeMap<String, String>, st: &DocState) -> String {
        let mut a: BTreeMap<String, String> = BTreeMap::new();
        for (k, v) in attrs {
            let lk = k.to_ascii_lowercase();
            if lk == "srcdoc" || (lower == "iframe" && (lk == "src" || lk == "sandbox")) {
                continue;
            }
            let val = if lk == "style" {
                Some(self.css(v))
            } else if lk == "srcset" {
                self.srcset(v)
            } else if lk == "media" {
                Some(self.media(v))
            } else if is_url_attr(&lk) {
                self.url_attr(lower, &lk, v)
            } else if lower == "meta" && lk == "content" && is_meta_color_scheme(attrs) {
                Some(resolve_scheme_value(v, self.scheme))
            } else {
                Some(v.clone())
            };
            if let Some(val) = val {
                a.insert(k.clone(), val);
            }
        }

        if let Some(inp) = st.inputs.get(&id)
            && lower == "input"
        {
            {
                if let Some(v) = &inp.val {
                    a.insert("value".into(), v.clone());
                }
                match inp.chk {
                    Some(true) => {
                        a.insert("checked".into(), String::new());
                    }
                    Some(false) => {
                        a.remove("checked");
                    }
                    None => {}
                }
            }
        }

        if st.root {
            let mut classes: Vec<&str> = Vec::new();
            if self.hover.contains(&id) {
                classes.push("dc-hover");
            }
            if self.focus == Some(id) {
                classes.push("dc-focus");
            }
            if self.active == Some(id) {
                classes.push("dc-active");
            }
            if !classes.is_empty() {
                let cur = a.remove("class").unwrap_or_default();
                let joined = if cur.trim().is_empty() {
                    classes.join(" ")
                } else {
                    format!("{cur} {}", classes.join(" "))
                };
                a.insert("class".into(), joined);
            }
            if let Some(t) = self.dom.top_layer.iter().find(|t| t.id == id) {
                match t.kind {
                    TopLayerKind::DialogModal => {
                        a.insert("open".into(), String::new());
                        a.insert("data-dc-modal".into(), String::new());
                        self.notes.insert("modal dialogs are shown open with the default backdrop tint; page ::backdrop styles are not applied".into());
                    }
                    TopLayerKind::Popover => {
                        a.insert("data-dc-popover".into(), String::new());
                    }
                }
            }
            if let Some((asset, _, _)) = self.dom.canvas_assets.get(&id)
                && let Some(url) = self.asset_url(asset)
            {
                let bg = format!(
                    "background-image:url(\"{url}\");background-size:100% 100%;background-repeat:no-repeat;"
                );
                let cur = a.remove("style").unwrap_or_default();
                let sep = if cur.trim().is_empty() || cur.trim_end().ends_with(';') { "" } else { ";" };
                a.insert("style".into(), format!("{cur}{sep}{bg}"));
                if lower == "video" {
                    a.insert("poster".into(), url);
                }
            }
        }

        let mut out = String::new();
        for (k, v) in &a {
            out.push(' ');
            out.push_str(k);
            if !v.is_empty() || !is_boolean_attr(k) {
                out.push_str("=\"");
                out.push_str(&esc_attr(v));
                out.push('"');
            }
        }
        out
    }

    /// A URL attribute: assets become `data:` URLs; hyperlinks stay; any other subresource URL
    /// (remote, relative or unknown) is dropped so the page never fetches.
    fn url_attr(&mut self, lower_tag: &str, attr: &str, v: &str) -> Option<String> {
        if forbidden_uri(v) {
            return None;
        }
        let t = v.trim();
        if let Some(url) = t.strip_prefix(ASSET_URL_PREFIX).and_then(|_| self.asset_url(t)) {
            return Some(url);
        }
        let hyperlink = attr == "href" && matches!(lower_tag, "a" | "area");
        let local = t.is_empty() || t.starts_with('#') || t.to_ascii_lowercase().starts_with("data:");
        if hyperlink || attr == "action" || attr == "formaction" || local {
            Some(v.to_string())
        } else {
            None
        }
    }

    fn srcset(&mut self, v: &str) -> Option<String> {
        let mut out = Vec::new();
        for cand in split_srcset(v) {
            let mut parts = cand.splitn(2, char::is_whitespace);
            let url = parts.next().unwrap_or("");
            let desc = parts.next().map(str::trim).unwrap_or("");
            if let Some(u) = self.url_attr("img", "src", url) {
                out.push(if desc.is_empty() { u } else { format!("{u} {desc}") });
            }
        }
        (!out.is_empty()).then(|| out.join(", "))
    }

    fn asset_url(&mut self, raw: &str) -> Option<String> {
        let hash = raw.trim().trim_start_matches(ASSET_URL_PREFIX).to_ascii_lowercase();
        let bytes = self.assets.get(&hash)?;
        let mime: String = self
            .doc
            .assets
            .get(&hash)
            .map(|e| e.mime.chars().filter(|c| !c.is_whitespace()).collect())
            .unwrap_or_else(|| "application/octet-stream".into());
        if forbidden_uri(&format!("data:{mime}")) {
            return None;
        }
        self.inlined.insert(hash);
        Some(format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        ))
    }

    /// CSS for a frozen page: the player's replay rewrites (`:defined`, legacy script sinks,
    /// `</style` breakout), assets inlined, remote URLs neutralised, top-layer pseudo-classes
    /// mapped onto the recorded state, and the color scheme resolved.
    fn css(&mut self, css: &str) -> String {
        let mut out = css.replace("</style", "<\\/style").replace("</STYLE", "<\\/STYLE");
        out = NOT_DEFINED_RE.replace_all(&out, "[data-dc-undefined]").into_owned();
        out = DEFINED_RE.replace_all(&out, ":not([data-dc-undefined])").into_owned();
        out = POPOVER_OPEN_RE.replace_all(&out, "[data-dc-popover]").into_owned();
        out = MODAL_RE.replace_all(&out, "[data-dc-modal]").into_owned();
        out = EXPRESSION_RE.replace_all(&out, "dc-blocked(").into_owned();
        out = BINDING_RE.replace_all(&out, "/* blocked */ --dc-blocked:").into_owned();
        out = IMPORT_RE
            .replace_all(&out, |c: &regex::Captures| {
                let raw = c.get(1).or_else(|| c.get(2)).map(|m| m.as_str()).unwrap_or("");
                match self.css_url(raw) {
                    Some(u) => format!("@import \"{u}\""),
                    None => "/* blocked */".to_string(),
                }
            })
            .into_owned();
        out = URL_RE
            .replace_all(&out, |c: &regex::Captures| {
                let raw = c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3)).map(|m| m.as_str()).unwrap_or("");
                match self.css_url(raw.trim()) {
                    Some(u) if u == raw => c[0].to_string(),
                    Some(u) => format!("url(\"{}\")", u.replace('"', "\\\"")),
                    None => "url(\"\")".to_string(),
                }
            })
            .into_owned();
        resolve_color_scheme_css(&out, self.scheme)
    }

    fn css_url(&mut self, raw: &str) -> Option<String> {
        if forbidden_uri(&unescape_css(raw)) || forbidden_uri(raw) {
            return None;
        }
        if raw.trim().starts_with(ASSET_URL_PREFIX) {
            return self.asset_url(raw);
        }
        let lower = raw.trim().to_ascii_lowercase();
        (lower.is_empty() || lower.starts_with('#') || lower.starts_with("data:")).then(|| raw.to_string())
    }

    fn media(&self, m: &str) -> String {
        resolve_color_scheme_css(m, self.scheme)
    }
}

static NOT_DEFINED_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i):not\(\s*:defined\s*\)").unwrap());
static DEFINED_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i):defined\b").unwrap());
static POPOVER_OPEN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i):popover-open\b").unwrap());
static MODAL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i):modal\b").unwrap());
static EXPRESSION_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)expression\s*\(").unwrap());
static BINDING_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(-moz-binding|behavior)\s*:").unwrap());
static IMPORT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)@import\s+(?:"((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)')"#).unwrap());
static URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)url\(\s*(?:"((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)'|([^)'"]*))\s*\)"#).unwrap()
});
static PREFERS_SCHEME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\(\s*prefers-color-scheme\s*:\s*(light|dark)\s*\)").unwrap());
static COLOR_SCHEME_DECL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(^|[\s;{])color-scheme\s*:\s*([^;}!]*)").unwrap());

/// Resolves the viewer-preference-dependent parts of CSS for `scheme`, so a standalone page
/// looks the same under any OS setting (the player gets this from its iframe's color-scheme):
/// `(prefers-color-scheme: X)` becomes an always-true or always-false media feature, and a
/// `color-scheme` that supports both schemes becomes the one chosen.
pub fn resolve_color_scheme_css(css: &str, scheme: ColorScheme) -> String {
    let want = scheme_name(scheme);
    let out = PREFERS_SCHEME_RE.replace_all(css, |c: &regex::Captures| {
        if c[1].eq_ignore_ascii_case(want) {
            "(min-width:0px)".to_string()
        } else {
            "(not (min-width:0px))".to_string()
        }
    });
    COLOR_SCHEME_DECL_RE
        .replace_all(&out, |c: &regex::Captures| {
            format!("{}color-scheme:{}", &c[1], resolve_scheme_value(&c[2], scheme))
        })
        .into_owned()
}

/// A `color-scheme` value listing both `light` and `dark` resolves to `scheme` (keeping `only`).
fn resolve_scheme_value(v: &str, scheme: ColorScheme) -> String {
    let words: Vec<String> = v.split_whitespace().map(|w| w.to_ascii_lowercase()).collect();
    if words.iter().any(|w| w == "light") && words.iter().any(|w| w == "dark") {
        let only = if words.iter().any(|w| w == "only") { " only" } else { "" };
        let trail = if v.ends_with(char::is_whitespace) { " " } else { "" };
        format!("{}{only}{trail}", scheme_name(scheme))
    } else {
        v.to_string()
    }
}

fn scheme_name(s: ColorScheme) -> &'static str {
    match s {
        ColorScheme::Light => "light",
        ColorScheme::Dark => "dark",
    }
}

fn is_meta_named(node: &DomNode, name: &str) -> bool {
    matches!(node, DomNode::Element { tag, attrs, .. }
        if tag.eq_ignore_ascii_case("meta") && attrs.get("name").is_some_and(|n| n.eq_ignore_ascii_case(name)))
}

fn is_meta_color_scheme(attrs: &BTreeMap<String, String>) -> bool {
    attrs.get("name").is_some_and(|n| n.eq_ignore_ascii_case("color-scheme"))
}

/// The player's forbidden schemes (`SCHEMA.md` §5 plus `data:application/xhtml+xml`).
fn forbidden_uri(v: &str) -> bool {
    let norm: String = v
        .chars()
        .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
        .flat_map(|c| c.to_lowercase())
        .collect();
    has_forbidden_uri(v) || norm.starts_with("data:application/xhtml+xml")
}

fn is_url_attr(lower: &str) -> bool {
    matches!(
        lower,
        "href" | "src" | "xlink:href" | "action" | "formaction" | "poster" | "data" | "background"
    )
}

fn split_srcset(v: &str) -> Vec<String> {
    // Commas separate candidates, except inside a data: URL token.
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_url = true;
    for ch in v.chars() {
        if ch == ',' && !(in_url && cur.trim_start().to_ascii_lowercase().starts_with("data:")) {
            if !cur.trim().is_empty() {
                out.push(cur.trim().to_string());
            }
            cur.clear();
            in_url = true;
            continue;
        }
        if ch.is_whitespace() && !cur.trim().is_empty() {
            in_url = false;
        }
        cur.push(ch);
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn unescape_css(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let mut hex = String::new();
        while hex.len() < 6 && chars.peek().is_some_and(|h| h.is_ascii_hexdigit()) {
            hex.push(chars.next().unwrap_or('0'));
        }
        if hex.is_empty() {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            if chars.peek().is_some_and(|w| w.is_whitespace()) {
                chars.next();
            }
            out.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('\u{fffd}'));
        }
    }
    out
}

fn is_void(lower: &str) -> bool {
    matches!(
        lower,
        "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta"
            | "param" | "source" | "track" | "wbr" | "keygen"
    )
}

fn is_boolean_attr(k: &str) -> bool {
    matches!(
        k,
        "checked" | "selected" | "open" | "disabled" | "hidden" | "readonly" | "required" | "multiple"
            | "data-dc-modal" | "data-dc-popover" | "data-dc-undefined"
    )
}

fn esc_text(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn esc_attr(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;")
}

fn num(v: f64) -> String {
    let r = (v * 100.0).round() / 100.0;
    if r.fract() == 0.0 { format!("{}", r as i64) } else { format!("{r}") }
}
