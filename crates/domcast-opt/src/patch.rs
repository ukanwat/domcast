use crate::optimize::collect_referenced_assets;
use crate::rewrite::{Hit, Rewriter, Scope, in_range, rewrite_timeline};
use domcast_format::{
    DcastArchive, DcastDocument, DcastError, DomNode, EventPayload, PtrEvent, Result,
    SelectorList,
};
use regex::{Captures, NoExpand, Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// Declarative patch specification matching `patches.json` in `CLI-AND-API.md`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatchSpec {
    pub ops: Vec<PatchOp>,
}

/// A single DOM/timeline rewrite operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum PatchOp {
    /// Replace plain text or `re:/pattern/[flags]` across text nodes, attrs, inputs, console, and network.
    Replace {
        #[serde(rename = "match")]
        pattern: String,
        with: String,
        #[serde(default)]
        selector: Option<String>,
        #[serde(default)]
        range: Option<[u64; 2]>,
    },
    /// Permanently wipe matching selector nodes and/or matching regex/string substrings.
    Redact {
        #[serde(default)]
        selector: Option<String>,
        #[serde(rename = "match", default)]
        pattern: Option<String>,
        #[serde(default)]
        placeholder: Option<String>,
        #[serde(default)]
        blur_class: Option<String>,
        #[serde(default)]
        range: Option<[u64; 2]>,
    },
    /// Delete matching elements cleanly across keyframes and mutations.
    Remove {
        selector: String,
        #[serde(default)]
        range: Option<[u64; 2]>,
    },
    /// Set (or remove if `value` is `None`) an attribute on matching elements.
    Set {
        selector: String,
        attr: String,
        #[serde(default)]
        value: Option<String>,
        #[serde(default)]
        range: Option<[u64; 2]>,
    },
}

#[derive(Debug, Clone, Default)]
pub struct PatchOpts {
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchReport {
    pub op_matches: Vec<usize>,
    pub total_matches: usize,
    pub applied: bool,
}

/// `match` value that selects every email, JWT, API key, and Luhn-valid card number
/// (the patterns `verify_no_pii` reports).
pub const PII_PRESET: &str = "preset:pii";

/// Compiled matcher supporting a literal substring, `re:/pattern/[i]`, or [`PII_PRESET`].
enum TextMatcher {
    Literal(String),
    Regex(Regex),
    Pii,
}

impl TextMatcher {
    fn compile(spec: &str) -> Result<Self> {
        if spec == PII_PRESET {
            Ok(TextMatcher::Pii)
        } else if let Some(rest) = spec.strip_prefix("re:/") {
            let last_slash = rest.rfind('/').ok_or_else(|| {
                DcastError::InvalidSelector(format!("invalid regex literal '{spec}': missing closing '/'"))
            })?;
            let pat = &rest[..last_slash];
            let flags = &rest[last_slash + 1..];
            let case_insensitive = flags.contains('i');
            let regex = RegexBuilder::new(pat)
                .case_insensitive(case_insensitive)
                .build()
                .map_err(|e| DcastError::InvalidSelector(format!("invalid regex '{pat}': {e}")))?;
            Ok(TextMatcher::Regex(regex))
        } else {
            Ok(TextMatcher::Literal(spec.to_string()))
        }
    }

    fn replace_in(&self, text: &str, replacement: &str) -> (String, usize) {
        match self {
            TextMatcher::Literal(lit) => {
                if lit.is_empty() {
                    return (text.to_string(), 0);
                }
                let count = text.matches(lit.as_str()).count();
                if count == 0 {
                    (text.to_string(), 0)
                } else {
                    (text.replace(lit.as_str(), replacement), count)
                }
            }
            TextMatcher::Regex(re) => {
                let count = re.find_iter(text).count();
                if count == 0 {
                    (text.to_string(), 0)
                } else {
                    (re.replace_all(text, replacement).into_owned(), count)
                }
            }
            TextMatcher::Pii => {
                let mut out = text.to_string();
                let mut count = 0usize;
                for re in [&*EMAIL_RE, &*JWT_RE, &*API_KEY_RE] {
                    let n = re.find_iter(&out).count();
                    if n > 0 {
                        out = re.replace_all(&out, NoExpand(replacement)).into_owned();
                        count += n;
                    }
                }
                let mut cards = 0usize;
                let replaced = CARD_CANDIDATE_RE.replace_all(&out, |c: &Captures| {
                    if is_card_number(&c[0]) {
                        cards += 1;
                        replacement.to_string()
                    } else {
                        c[0].to_string()
                    }
                });
                if cards > 0 {
                    out = replaced.into_owned();
                    count += cards;
                }
                (out, count)
            }
        }
    }
}

/// Redacts every PII match ([`PII_PRESET`]) across the archive with `[REDACTED]`.
pub fn redact_pii(archive: &mut DcastArchive) -> Result<PatchReport> {
    let spec = PatchSpec {
        ops: vec![PatchOp::Redact {
            selector: None,
            pattern: Some(PII_PRESET.to_string()),
            placeholder: None,
            blur_class: None,
            range: None,
        }],
    };
    patch(archive, &spec, &PatchOpts::default())
}

/// Applies a `PatchSpec` to an archive. When `opts.dry_run` is true, returns exact
/// match counts without mutating `archive`.
pub fn patch(
    archive: &mut DcastArchive,
    spec: &PatchSpec,
    opts: &PatchOpts,
) -> Result<PatchReport> {
    if opts.dry_run {
        let mut clone = archive.clone();
        let report = apply_patch_inner(&mut clone, spec)?;
        return Ok(PatchReport {
            applied: false,
            ..report
        });
    }
    let report = apply_patch_inner(archive, spec)?;
    // Bytes only redacted or removed nodes used must not ship in the output.
    let referenced = collect_referenced_assets(&archive.doc);
    archive.doc.assets.retain(|k, _| referenced.contains(k));
    archive.assets.retain(|k, _| referenced.contains(k));
    archive.rebuild_asset_offsets()?;
    Ok(PatchReport {
        applied: true,
        ..report
    })
}

/// Every op goes through [`rewrite_timeline`]: a selector op gets the [`Scope`] of nodes the
/// selector matches at any moment (see `rewrite.rs`); text ops without a selector get every node,
/// plus the non-DOM text a recording carries (console, network, markers, pages, navigation,
/// stylesheets, annotations).
fn apply_patch_inner(archive: &mut DcastArchive, spec: &PatchSpec) -> Result<PatchReport> {
    let mut op_matches = Vec::with_capacity(spec.ops.len());
    let mut total_matches = 0usize;
    let doc = &mut archive.doc;

    for op in &spec.ops {
        let count = match op {
            PatchOp::Replace {
                pattern,
                with,
                selector,
                range,
            } => {
                let matcher = TextMatcher::compile(pattern)?;
                replace_text(doc, &matcher, with, selector.as_deref(), *range)?
            }
            PatchOp::Redact {
                selector,
                pattern,
                placeholder,
                blur_class,
                range,
            } => {
                let mut count = 0usize;
                if let Some(sel) = selector {
                    let scope = Scope::of_selector(doc, SelectorList::parse(sel)?, *range);
                    let mut rw = RedactRw {
                        placeholder: placeholder.as_deref().unwrap_or("••••-••••"),
                        blur_class: blur_class.as_deref(),
                    };
                    // Redaction is permanent: a node that matched is erased everywhere its
                    // content appears in the file, not only inside the range.
                    rewrite_timeline(doc, &scope, &mut rw, *range, true);
                    count += scope.matched_count();
                }
                if let Some(pat) = pattern {
                    let matcher = TextMatcher::compile(pat)?;
                    let ph = placeholder.as_deref().unwrap_or("[REDACTED]");
                    count += replace_text(doc, &matcher, ph, None, *range)?;
                }
                count
            }
            PatchOp::Remove { selector, range } => {
                let scope = Scope::of_selector(doc, SelectorList::parse(selector)?, *range);
                rewrite_timeline(doc, &scope, &mut RemoveRw, *range, false);
                scope.matched_count()
            }
            PatchOp::Set {
                selector,
                attr,
                value,
                range,
            } => {
                let scope = Scope::of_selector(doc, SelectorList::parse(selector)?, *range);
                let mut rw = SetRw {
                    attr,
                    value: value.as_deref(),
                };
                rewrite_timeline(doc, &scope, &mut rw, *range, false);
                scope.matched_count()
            }
        };
        op_matches.push(count);
        total_matches += count;
    }

    Ok(PatchReport {
        op_matches,
        total_matches,
        applied: true,
    })
}

/// Text replacement in the nodes a selector matches at any moment (or every node), and, without
/// a selector, in every other text the recording carries.
fn replace_text(
    doc: &mut DcastDocument,
    matcher: &TextMatcher,
    with: &str,
    selector: Option<&str>,
    range: Option<[u64; 2]>,
) -> Result<usize> {
    let scope = match selector {
        Some(s) => Scope::of_selector(doc, SelectorList::parse(s)?, range),
        None => Scope::All,
    };
    let mut rw = ReplaceRw {
        matcher,
        with,
        count: 0,
    };
    rewrite_timeline(doc, &scope, &mut rw, range, false);
    if selector.is_none() {
        replace_outside_dom(doc, &mut rw, range);
    }
    Ok(rw.count)
}

fn replace_outside_dom(doc: &mut DcastDocument, rw: &mut ReplaceRw, range: Option<[u64; 2]>) {
    for ev in &mut doc.events {
        if !in_range(ev.t, range) {
            continue;
        }
        match &mut ev.payload {
            EventPayload::Kf(kf) => {
                for s in &mut kf.frame.sheets {
                    rw.apply(&mut s.css);
                }
                rw.apply(&mut kf.frame.title);
            }
            EventPayload::Css(c) => {
                if let Some(css) = c.css.as_mut() {
                    rw.apply(css);
                }
                if let Some(rule) = c.rule.as_mut() {
                    rw.apply(rule);
                }
            }
            EventPayload::Log(log) => rw.apply(&mut log.text),
            EventPayload::Net(net) => {
                rw.apply(&mut net.url);
                if let Some(b) = net.req_body.as_mut() {
                    rw.apply(b);
                }
                if let Some(b) = net.res_body.as_mut() {
                    rw.apply(b);
                }
            }
            EventPayload::Mark(mark) => {
                if let Some(l) = mark.label.as_mut() {
                    rw.apply(l);
                }
            }
            EventPayload::Nav(nav) => {
                rw.apply(&mut nav.url);
                rw.apply(&mut nav.title);
            }
            _ => {}
        }
    }
    for a in &mut doc.annotations {
        if in_range(a.t, range) {
            rw.apply(&mut a.text);
        }
    }
    if range.is_none() {
        for p in &mut doc.meta.pages {
            rw.apply(&mut p.url);
            rw.apply(&mut p.title);
        }
        for m in &mut doc.meta.markers {
            if let Some(l) = m.label.as_mut() {
                rw.apply(l);
            }
        }
        rw.apply(&mut doc.meta.url);
        rw.apply(&mut doc.meta.title);
    }
}

/// Attributes a redacted element keeps: the ones that only shape its box. A redacted element
/// keeps its box and loses its content, so every other attribute (links, `data-*`, `srcset`,
/// `title`, ARIA text, media sources, …) is dropped, with no list of "sensitive" ones to keep
/// up to date. `data-dc-*` is domcast's own replay plumbing.
const LAYOUT_ATTRS: &[&str] = &[
    "class", "style", "id", "width", "height", "role", "type", "hidden", "dir", "lang", "colspan",
    "rowspan",
];

fn is_layout_attr(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    LAYOUT_ATTRS.contains(&lower.as_str()) || lower.starts_with("data-dc-")
}

static CSS_URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)url\(\s*(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^)'"]*)\s*\)"#).unwrap()
});

/// Inline style of a redacted element: images it paints (`background-image`, masks, …) are blanked.
fn blank_css_urls(style: &str) -> String {
    CSS_URL_RE.replace_all(style, "none").into_owned()
}

struct RedactRw<'a> {
    placeholder: &'a str,
    blur_class: Option<&'a str>,
}

impl RedactRw<'_> {
    fn with_blur(&self, class: &str) -> String {
        let Some(cls) = self.blur_class else {
            return class.to_string();
        };
        if class.split_whitespace().any(|t| t == cls) {
            class.to_string()
        } else if class.trim().is_empty() {
            cls.to_string()
        } else {
            format!("{} {cls}", class.trim())
        }
    }
}

impl Rewriter for RedactRw<'_> {
    fn element(&mut self, hit: Hit, _tag: &str, attrs: &mut BTreeMap<String, String>) -> bool {
        if hit.inside {
            attrs.retain(|k, _| is_layout_attr(k));
            if let Some(st) = attrs.get_mut("style") {
                *st = blank_css_urls(st);
            }
        }
        if hit.matched && self.blur_class.is_some() {
            let cur = attrs.get("class").cloned().unwrap_or_default();
            attrs.insert("class".into(), self.with_blur(&cur));
        }
        true
    }

    fn text(&mut self, hit: Hit, text: &mut String) {
        if hit.inside && !text.trim().is_empty() {
            *text = self.placeholder.to_string();
        }
    }

    fn attr_change(&mut self, hit: Hit, name: &str, val: &mut Option<String>) -> bool {
        // The attribute never exists on a redacted node, so the change does not either.
        if hit.inside && !is_layout_attr(name) {
            return false;
        }
        let Some(v) = val.as_mut() else { return true };
        if hit.inside && name.eq_ignore_ascii_case("style") {
            *v = blank_css_urls(v);
        }
        if hit.matched && name.eq_ignore_ascii_case("class") {
            *v = self.with_blur(v);
        }
        true
    }

    fn canvas(&mut self, hit: Hit) -> bool {
        !hit.inside
    }

    fn frame_sheet(&mut self, hit: Hit, css: &mut String) {
        if hit.inside {
            *css = blank_css_urls(css);
        }
    }

    fn input_value(&mut self, hit: Hit, val: &mut Option<String>) {
        if hit.inside && val.is_some() {
            *val = Some(self.placeholder.to_string());
        }
    }

    fn pointer(&mut self, ptr: &mut PtrEvent) {
        if let Some(l) = ptr.label.as_mut() {
            *l = self.placeholder.to_string();
        }
        if let Some(loc) = ptr.loc.as_mut() {
            loc.name = self.placeholder.to_string();
            for f in [&mut loc.label, &mut loc.text] {
                if f.is_some() {
                    *f = Some(self.placeholder.to_string());
                }
            }
        }
    }
}

struct ReplaceRw<'a> {
    matcher: &'a TextMatcher,
    with: &'a str,
    count: usize,
}

impl ReplaceRw<'_> {
    fn apply(&mut self, s: &mut String) {
        let (out, n) = self.matcher.replace_in(s, self.with);
        if n > 0 {
            *s = out;
            self.count += n;
        }
    }
}

impl Rewriter for ReplaceRw<'_> {
    fn element(&mut self, hit: Hit, _tag: &str, attrs: &mut BTreeMap<String, String>) -> bool {
        if hit.inside {
            for v in attrs.values_mut() {
                self.apply(v);
            }
        }
        true
    }

    fn text(&mut self, hit: Hit, text: &mut String) {
        if hit.inside {
            self.apply(text);
        }
    }

    fn attr_change(&mut self, hit: Hit, _name: &str, val: &mut Option<String>) -> bool {
        if hit.inside
            && let Some(v) = val.as_mut()
        {
            self.apply(v);
        }
        true
    }

    fn input_value(&mut self, hit: Hit, val: &mut Option<String>) {
        if hit.inside
            && let Some(v) = val.as_mut()
        {
            self.apply(v);
        }
    }

    fn pointer(&mut self, ptr: &mut PtrEvent) {
        if let Some(l) = ptr.label.as_mut() {
            self.apply(l);
        }
        if let Some(loc) = ptr.loc.as_mut() {
            self.apply(&mut loc.name);
            if let Some(l) = loc.label.as_mut() {
                self.apply(l);
            }
            if let Some(t) = loc.text.as_mut() {
                self.apply(t);
            }
        }
    }
}

struct RemoveRw;

impl Rewriter for RemoveRw {
    fn element(&mut self, hit: Hit, _tag: &str, _attrs: &mut BTreeMap<String, String>) -> bool {
        !hit.matched
    }
}

struct SetRw<'a> {
    attr: &'a str,
    value: Option<&'a str>,
}

impl Rewriter for SetRw<'_> {
    fn element(&mut self, hit: Hit, _tag: &str, attrs: &mut BTreeMap<String, String>) -> bool {
        if hit.matched {
            match self.value {
                Some(v) => {
                    attrs.insert(self.attr.to_string(), v.to_string());
                }
                None => {
                    attrs.remove(self.attr);
                }
            }
        }
        true
    }

    fn attr_change(&mut self, hit: Hit, name: &str, val: &mut Option<String>) -> bool {
        if hit.matched && name == self.attr {
            *val = self.value.map(str::to_string);
        }
        true
    }
}

// ---------------------------------------------------------------------------
// verify_no_pii
// ---------------------------------------------------------------------------

static EMAIL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").unwrap());
static JWT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}").unwrap()
});
static API_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:sk-[A-Za-z0-9_-]{16,}|ghp_[A-Za-z0-9]{20,}|gho_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16})\b")
        .unwrap()
});
static CARD_CANDIDATE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:\d[ -]*?){13,19}\b").unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PiiKind {
    Email,
    Jwt,
    ApiKey,
    CreditCard,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PiiFinding {
    pub kind: PiiKind,
    pub location: String,
    pub t_ms: u64,
    pub node_id: Option<u32>,
    pub preview: String,
}

/// Scans every text node, attribute, input value, click label, console log, network event, and
/// annotation for
/// residual emails, JWTs, API keys (`sk-`, `ghp_`, `AKIA`), and Luhn-valid credit cards.
pub fn verify_no_pii(archive: &DcastArchive) -> Vec<PiiFinding> {
    let mut findings = Vec::new();
    for ev in &archive.doc.events {
        match &ev.payload {
            EventPayload::Kf(kf) => {
                scan_node_pii(ev.t, &kf.frame.tree, &mut findings);
                for inp in &kf.frame.inputs {
                    if let Some(v) = &inp.val {
                        scan_str_pii(ev.t, Some(inp.id), "input.val", v, &mut findings);
                    }
                }
            }
            EventPayload::Mut(m) => {
                for add in &m.add {
                    scan_node_pii(ev.t, &add.n, &mut findings);
                }
                for (id, txt) in &m.txt {
                    scan_str_pii(ev.t, Some(*id), "mut.txt", txt, &mut findings);
                }
                for (id, name, val) in &m.attr {
                    if let Some(v) = val {
                        scan_str_pii(ev.t, Some(*id), &format!("mut.attr[{name}]"), v, &mut findings);
                    }
                }
            }
            EventPayload::Inp(inp) => {
                if let Some(v) = &inp.val {
                    scan_str_pii(ev.t, Some(inp.id), "inp.val", v, &mut findings);
                }
            }
            EventPayload::Log(log) => {
                scan_str_pii(ev.t, None, "console.log", &log.text, &mut findings);
            }
            EventPayload::Net(net) => {
                scan_str_pii(ev.t, None, "net.url", &net.url, &mut findings);
                if let Some(rb) = &net.req_body {
                    scan_str_pii(ev.t, None, "net.reqBody", rb, &mut findings);
                }
                if let Some(rb) = &net.res_body {
                    scan_str_pii(ev.t, None, "net.resBody", rb, &mut findings);
                }
            }
            EventPayload::Ptr(ptr) => {
                if let Some(l) = &ptr.label {
                    scan_str_pii(ev.t, ptr.id, "ptr.label", l, &mut findings);
                }
                if let Some(loc) = &ptr.loc {
                    for v in [Some(&loc.name), loc.label.as_ref(), loc.text.as_ref()].into_iter().flatten() {
                        scan_str_pii(ev.t, ptr.id, "ptr.loc", v, &mut findings);
                    }
                }
            }
            _ => {}
        }
    }
    for a in &archive.doc.annotations {
        scan_str_pii(a.t, a.target.as_ref().and_then(|t| t.id), "annotation.text", &a.text, &mut findings);
    }
    findings
}

fn scan_node_pii(t_ms: u64, node: &DomNode, out: &mut Vec<PiiFinding>) {
    match node {
        DomNode::Text { id, text } => scan_str_pii(t_ms, Some(*id), "dom.text", text, out),
        DomNode::Element {
            id,
            attrs,
            children,
            ..
        } => {
            for (k, v) in attrs {
                scan_str_pii(t_ms, Some(*id), &format!("dom.attr[{k}]"), v, out);
            }
            for c in children {
                scan_node_pii(t_ms, c, out);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                scan_node_pii(t_ms, c, out);
            }
        }
        DomNode::Frame { frame, .. } => {
            scan_node_pii(t_ms, &frame.tree, out);
        }
        _ => {}
    }
}

fn scan_str_pii(
    t_ms: u64,
    node_id: Option<u32>,
    location: &str,
    text: &str,
    out: &mut Vec<PiiFinding>,
) {
    for m in EMAIL_RE.find_iter(text) {
        out.push(PiiFinding {
            kind: PiiKind::Email,
            location: location.to_string(),
            t_ms,
            node_id,
            preview: mask_preview(m.as_str()),
        });
    }
    for m in JWT_RE.find_iter(text) {
        out.push(PiiFinding {
            kind: PiiKind::Jwt,
            location: location.to_string(),
            t_ms,
            node_id,
            preview: mask_preview(m.as_str()),
        });
    }
    for m in API_KEY_RE.find_iter(text) {
        out.push(PiiFinding {
            kind: PiiKind::ApiKey,
            location: location.to_string(),
            t_ms,
            node_id,
            preview: mask_preview(m.as_str()),
        });
    }
    for m in CARD_CANDIDATE_RE.find_iter(text) {
        if is_card_number(m.as_str()) {
            let digits: String = m.as_str().chars().filter(|c| c.is_ascii_digit()).collect();
            out.push(PiiFinding {
                kind: PiiKind::CreditCard,
                location: location.to_string(),
                t_ms,
                node_id,
                preview: mask_preview(&digits),
            });
        }
    }
}

fn mask_preview(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= 6 {
        "***".to_string()
    } else {
        let head: String = chars[..3].iter().collect();
        let tail: String = chars[chars.len() - 2..].iter().collect();
        format!("{head}***{tail}")
    }
}

fn is_card_number(candidate: &str) -> bool {
    let digits: String = candidate.chars().filter(|c| c.is_ascii_digit()).collect();
    (13..=19).contains(&digits.len()) && luhn_check(&digits)
}

fn luhn_check(digits: &str) -> bool {
    let mut sum = 0u32;
    let mut alt = false;
    for c in digits.chars().rev() {
        let Some(mut d) = c.to_digit(10) else {
            return false;
        };
        if alt {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        alt = !alt;
    }
    sum.is_multiple_of(10)
}
