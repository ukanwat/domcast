use crate::optimize::collect_referenced_assets;
use crate::normalize;
use crate::rewrite::{Eval, Hit, Key, RewriteWalk, Rewriter, Scope, ScopeWalk, in_range, rewrite_timeline};
use domcast_format::{
    DcastArchive, DcastDocument, DcastError, DcastEvent, DcastMeta, DomNode, EventPayload, PtrEvent,
    Result, SelectorList,
};
use regex::{Captures, NoExpand, Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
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

    fn is_match(&self, text: &str) -> bool {
        match self {
            TextMatcher::Literal(lit) => !lit.is_empty() && text.contains(lit.as_str()),
            TextMatcher::Regex(re) => re.is_match(text),
            TextMatcher::Pii => {
                EMAIL_RE.is_match(text)
                    || JWT_RE.is_match(text)
                    || API_KEY_RE.is_match(text)
                    || CARD_CANDIDATE_RE.find_iter(text).any(|m| is_card_number(m.as_str()))
            }
        }
    }

    /// Whether the rule matches any normalised view of `text` (see [`crate::normalize`]).
    fn matches_normalized(&self, text: &str) -> bool {
        normalize::views(text).iter().any(|v| self.is_match(v))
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
    // Pass A finds the matching fields without changing anything; pass B rewrites them.
    let mut scan = ScanRw {
        matcher,
        fields: HashSet::new(),
    };
    rewrite_timeline(doc, &scope, &mut scan, range, false);
    let mut rw = ReplaceRw {
        matcher,
        with,
        fields: scan.fields,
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
        if in_range(ev.t, range) {
            replace_outside_event(ev, rw);
        }
    }
    for a in &mut doc.annotations {
        if in_range(a.t, range) {
            rw.apply(&mut a.text);
        }
    }
    if range.is_none() {
        replace_in_meta(&mut doc.meta, rw);
    }
}

/// The text of one event that is not a DOM field.
fn replace_outside_event(ev: &mut DcastEvent, rw: &mut ReplaceRw) {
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

/// The recording's pages, markers, URL and title.
fn replace_in_meta(meta: &mut DcastMeta, rw: &mut ReplaceRw) {
    for p in &mut meta.pages {
        rw.apply(&mut p.url);
        rw.apply(&mut p.title);
    }
    for m in &mut meta.markers {
        if let Some(l) = m.label.as_mut() {
            rw.apply(l);
        }
    }
    rw.apply(&mut meta.url);
    rw.apply(&mut meta.title);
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

/// One field of one node: its text, one attribute, or its form value (the `value` attribute
/// and the typed value are one field).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Field {
    Text,
    Attr(String),
    Value,
}

fn attr_field(name: &str) -> Field {
    if name.eq_ignore_ascii_case("value") {
        Field::Value
    } else {
        Field::Attr(name.to_string())
    }
}

/// Pass A of a text rule: every (node, field) whose normalised value matches at any moment.
struct ScanRw<'a> {
    matcher: &'a TextMatcher,
    fields: HashSet<(Key, Field)>,
}

impl ScanRw<'_> {
    fn see(&mut self, hit: Hit, field: Field, v: &str) {
        if hit.inside && self.matcher.matches_normalized(v) {
            self.fields.insert((hit.key, field));
        }
    }
}

impl Rewriter for ScanRw<'_> {
    fn element(&mut self, hit: Hit, _tag: &str, attrs: &mut BTreeMap<String, String>) -> bool {
        for (k, v) in attrs.iter() {
            self.see(hit, attr_field(k), v);
        }
        true
    }

    fn text(&mut self, hit: Hit, text: &mut String) {
        self.see(hit, Field::Text, text);
    }

    fn attr_change(&mut self, hit: Hit, name: &str, val: &mut Option<String>) -> bool {
        if let Some(v) = val {
            self.see(hit, attr_field(name), v);
        }
        true
    }

    fn input_value(&mut self, hit: Hit, val: &mut Option<String>) {
        if let Some(v) = val {
            self.see(hit, Field::Value, v);
        }
    }
}

/// Pass B of a text rule. A field that matched at any moment is rewritten at every moment:
/// where a value contains the match literally, the match is replaced (keeping its context);
/// any other value of that field (a keystroke prefix, an encoded copy, an earlier version) is
/// replaced whole. Strings outside the DOM are rewritten the same way when they match.
struct ReplaceRw<'a> {
    matcher: &'a TextMatcher,
    with: &'a str,
    fields: HashSet<(Key, Field)>,
    count: usize,
}

impl ReplaceRw<'_> {
    /// Rewrites a value of a field that matched at some moment.
    fn rewrite(&mut self, s: &mut String) {
        if s.trim().is_empty() || s == self.with {
            return;
        }
        let (out, n) = self.matcher.replace_in(s, self.with);
        if n > 0 && !self.matcher.matches_normalized(&out) {
            *s = out;
            self.count += n;
        } else {
            *s = self.with.to_string();
            self.count += 1;
        }
    }

    /// A string that is not a DOM field: rewritten when it matches itself.
    fn apply(&mut self, s: &mut String) {
        if self.matcher.matches_normalized(s) {
            self.rewrite(s);
        }
    }

    fn field(&mut self, hit: Hit, field: Field, s: &mut String) {
        if hit.inside && self.fields.contains(&(hit.key, field)) {
            self.rewrite(s);
        }
    }
}

impl Rewriter for ReplaceRw<'_> {
    fn element(&mut self, hit: Hit, _tag: &str, attrs: &mut BTreeMap<String, String>) -> bool {
        for (k, v) in attrs.iter_mut() {
            self.field(hit, attr_field(k), v);
        }
        true
    }

    fn text(&mut self, hit: Hit, text: &mut String) {
        self.field(hit, Field::Text, text);
    }

    fn attr_change(&mut self, hit: Hit, name: &str, val: &mut Option<String>) -> bool {
        if let Some(v) = val.as_mut() {
            self.field(hit, attr_field(name), v);
        }
        true
    }

    fn input_value(&mut self, hit: Hit, val: &mut Option<String>) {
        if let Some(v) = val.as_mut() {
            self.field(hit, Field::Value, v);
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
// LivePatch: the same ops, one event at a time (live streams)
// ---------------------------------------------------------------------------

/// What one op does to nodes in its scope (the file path builds the same rewriters).
enum LiveKind {
    Redact { placeholder: String, blur_class: Option<String> },
    Text { matcher: TextMatcher, with: String, fields: HashSet<(Key, Field)> },
    Remove,
    Set { attr: String, value: Option<String> },
}

struct LiveOp {
    kind: LiveKind,
    /// The selector's scope, grown event by event; `None`: every node (text ops without one).
    walk: Option<ScopeWalk>,
    all: Scope,
    rewrite: RewriteWalk,
    range: Option<[u64; 2]>,
    /// The op rewrites events outside its range too (redaction is permanent).
    all_time: bool,
    /// Text outside the DOM is rewritten too (text ops without a selector).
    outside_dom: bool,
}

/// A [`PatchSpec`] applied to events as they are produced (a live stream, before anything
/// leaves the machine). It is [`patch`]'s own code, fed one event at a time: each op's
/// [`Scope`] grows with the events seen so far, and the event is rewritten by the same
/// [`Rewriter`]s. So each event comes out exactly as the file of the recording so far would
/// have it. What a stream cannot do is reach back: a node that only starts to match after it
/// was sent (an attribute change, a move into a matched element) is covered from then on.
pub struct LivePatch {
    ops: Vec<LiveOp>,
}

impl LivePatch {
    pub fn new(spec: &PatchSpec) -> Result<Self> {
        let mut ops = Vec::new();
        let selector_op = |kind, selector: &str, range: Option<[u64; 2]>, all_time| -> Result<LiveOp> {
            Ok(LiveOp {
                kind,
                walk: Some(ScopeWalk::new(SelectorList::parse(selector)?, range, Eval::Incremental)),
                all: Scope::All,
                rewrite: RewriteWalk::default(),
                range,
                all_time,
                outside_dom: false,
            })
        };
        let text_op = |pattern: &str, with: &str, selector: Option<&str>, range| -> Result<LiveOp> {
            let kind = LiveKind::Text { matcher: TextMatcher::compile(pattern)?, with: with.to_string(), fields: HashSet::new() };
            match selector {
                Some(sel) => selector_op(kind, sel, range, false),
                None => Ok(LiveOp {
                    kind,
                    walk: None,
                    all: Scope::All,
                    rewrite: RewriteWalk::default(),
                    range,
                    all_time: false,
                    outside_dom: true,
                }),
            }
        };
        for op in &spec.ops {
            match op {
                PatchOp::Replace { pattern, with, selector, range } => {
                    ops.push(text_op(pattern, with, selector.as_deref(), *range)?);
                }
                PatchOp::Redact { selector, pattern, placeholder, blur_class, range } => {
                    if let Some(sel) = selector {
                        let kind = LiveKind::Redact {
                            placeholder: placeholder.clone().unwrap_or_else(|| "••••-••••".into()),
                            blur_class: blur_class.clone(),
                        };
                        ops.push(selector_op(kind, sel, *range, true)?);
                    }
                    if let Some(pat) = pattern {
                        ops.push(text_op(pat, placeholder.as_deref().unwrap_or("[REDACTED]"), None, *range)?);
                    }
                }
                PatchOp::Remove { selector, range } => ops.push(selector_op(LiveKind::Remove, selector, *range, false)?),
                PatchOp::Set { selector, attr, value, range } => ops.push(selector_op(
                    LiveKind::Set { attr: attr.clone(), value: value.clone() },
                    selector,
                    *range,
                    false,
                )?),
            }
        }
        Ok(Self { ops })
    }

    /// Applies every op to `ev`, in order. Returns false if the event is to be dropped (left
    /// empty, or the pixels/playback of a removed or redacted node).
    pub fn apply(&mut self, ev: &mut DcastEvent) -> bool {
        self.ops.iter_mut().all(|op| op.apply(ev))
    }

    /// Applies the text ops without a selector or range to the recording's metadata (page
    /// URLs and titles, markers), as [`patch`] does.
    pub fn apply_meta(&mut self, meta: &mut DcastMeta) {
        for op in &mut self.ops {
            if let (LiveKind::Text { matcher, with, fields }, true, None) = (&mut op.kind, op.outside_dom, op.range) {
                let mut rw = ReplaceRw { matcher, with, fields: std::mem::take(fields), count: 0 };
                replace_in_meta(meta, &mut rw);
                *fields = rw.fields;
            }
        }
    }
}

impl LiveOp {
    fn apply(&mut self, ev: &mut DcastEvent) -> bool {
        // Pass 1: the scope after this event (the state it leads to, with every ancestor).
        if let Some(w) = self.walk.as_mut() {
            w.observe(ev);
        }
        if !self.all_time && !in_range(ev.t, self.range) {
            return true;
        }
        let (scope, orig) = match &self.walk {
            Some(w) => (&w.scope, w.dom.as_ref()),
            None => (&self.all, None),
        };
        // Pass 2: the event, rewritten.
        match &mut self.kind {
            LiveKind::Redact { placeholder, blur_class } => {
                let mut rw = RedactRw { placeholder, blur_class: blur_class.as_deref() };
                self.rewrite.event(ev, scope, &mut rw, orig)
            }
            LiveKind::Remove => self.rewrite.event(ev, scope, &mut RemoveRw, orig),
            LiveKind::Set { attr, value } => {
                let mut rw = SetRw { attr, value: value.as_deref() };
                self.rewrite.event(ev, scope, &mut rw, orig)
            }
            LiveKind::Text { matcher, with, fields } => {
                // Pass A on this event adds the fields it shows matching; pass B rewrites
                // every field that matched so far.
                let mut scan = ScanRw { matcher, fields: std::mem::take(fields) };
                RewriteWalk::default().event(&mut ev.clone(), scope, &mut scan, orig);
                let mut rw = ReplaceRw { matcher, with, fields: scan.fields, count: 0 };
                let keep = self.rewrite.event(ev, scope, &mut rw, orig);
                if self.outside_dom {
                    replace_outside_event(ev, &mut rw);
                }
                *fields = rw.fields;
                keep
            }
        }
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

#[derive(Debug, Clone, Copy, PartialEq, Hash, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PiiKind {
    Email,
    Jwt,
    ApiKey,
    CreditCard,
    /// A string still matching a text rule's own pattern (`verify_patterns`).
    Pattern,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PiiFinding {
    pub kind: PiiKind,
    pub location: String,
    pub t_ms: u64,
    pub node_id: Option<u32>,
    pub preview: String,
}

/// Scans every string a recording carries (DOM text and attributes, form values, click labels,
/// console and network traces, navigation, markers, page titles/URLs, annotations), in every
/// normalised view ([`crate::normalize`]), for residual emails, JWTs, API keys (`sk-`, `ghp_`,
/// `AKIA`), and Luhn-valid credit cards. Every state of the recording is made of these strings,
/// so a clean scan means no state shows one.
pub fn verify_no_pii(archive: &DcastArchive) -> Vec<PiiFinding> {
    let mut findings = Vec::new();
    walk_strings(archive, &mut |t, node, loc, s| scan_str_pii(t, node, loc, s, &mut findings));
    findings
}

/// Whether a text rule's `match` value matches any normalised view of `s`.
pub fn pattern_matches(pattern: &str, s: &str) -> Result<bool> {
    Ok(TextMatcher::compile(pattern)?.matches_normalized(s))
}

/// Like [`verify_no_pii`], for the `match` values of text rules (`re:/…/`, literals,
/// `preset:pii`): reports every string whose normalised view still matches one of them.
pub fn verify_patterns(archive: &DcastArchive, patterns: &[String]) -> Result<Vec<PiiFinding>> {
    let matchers = patterns.iter().map(|p| TextMatcher::compile(p)).collect::<Result<Vec<_>>>()?;
    let mut findings = Vec::new();
    walk_strings(archive, &mut |t, node, loc, s| {
        if matchers.iter().any(|m| m.matches_normalized(s)) {
            findings.push(PiiFinding {
                kind: PiiKind::Pattern,
                location: loc.to_string(),
                t_ms: t,
                node_id: node,
                preview: mask_preview(s),
            });
        }
    });
    Ok(findings)
}

/// Called with (time, node id, location, string) for every string a recording carries.
type StringVisitor<'a> = dyn FnMut(u64, Option<u32>, &str, &str) + 'a;

fn walk_strings(archive: &DcastArchive, f: &mut StringVisitor) {
    for ev in &archive.doc.events {
        match &ev.payload {
            EventPayload::Kf(kf) => {
                walk_node(ev.t, &kf.frame.tree, f);
                for inp in &kf.frame.inputs {
                    if let Some(v) = &inp.val {
                        f(ev.t, Some(inp.id), "input.val", v);
                    }
                }
            }
            EventPayload::Mut(m) => {
                for add in &m.add {
                    walk_node(ev.t, &add.n, f);
                }
                for (id, txt) in &m.txt {
                    f(ev.t, Some(*id), "mut.txt", txt);
                }
                for (id, name, val) in &m.attr {
                    if let Some(v) = val {
                        f(ev.t, Some(*id), &format!("mut.attr[{name}]"), v);
                    }
                }
            }
            EventPayload::Inp(inp) => {
                if let Some(v) = &inp.val {
                    f(ev.t, Some(inp.id), "inp.val", v);
                }
            }
            EventPayload::Log(log) => {
                f(ev.t, None, "console.log", &log.text);
            }
            EventPayload::Net(net) => {
                f(ev.t, None, "net.url", &net.url);
                if let Some(rb) = &net.req_body {
                    f(ev.t, None, "net.reqBody", rb);
                }
                if let Some(rb) = &net.res_body {
                    f(ev.t, None, "net.resBody", rb);
                }
            }
            EventPayload::Ptr(ptr) => {
                if let Some(l) = &ptr.label {
                    f(ev.t, ptr.id, "ptr.label", l);
                }
                if let Some(loc) = &ptr.loc {
                    for v in [Some(&loc.name), loc.label.as_ref(), loc.text.as_ref()].into_iter().flatten() {
                        f(ev.t, ptr.id, "ptr.loc", v);
                    }
                }
            }
            _ => {}
        }
    }
    for ev in &archive.doc.events {
        match &ev.payload {
            EventPayload::Nav(nav) => {
                f(ev.t, None, "nav.url", &nav.url);
                f(ev.t, None, "nav.title", &nav.title);
            }
            EventPayload::Mark(m) => {
                if let Some(l) = &m.label {
                    f(ev.t, m.id, "mark.label", l);
                }
            }
            EventPayload::Kf(kf) => f(ev.t, None, "frame.title", &kf.frame.title),
            _ => {}
        }
    }
    for p in &archive.doc.meta.pages {
        f(p.t, None, "meta.pages.url", &p.url);
        f(p.t, None, "meta.pages.title", &p.title);
    }
    f(0, None, "meta.url", &archive.doc.meta.url);
    f(0, None, "meta.title", &archive.doc.meta.title);
    for a in &archive.doc.annotations {
        f(a.t, a.target.as_ref().and_then(|t| t.id), "annotation.text", &a.text);
    }
}

fn walk_node(t_ms: u64, node: &DomNode, f: &mut StringVisitor) {
    match node {
        DomNode::Text { id, text } => f(t_ms, Some(*id), "dom.text", text),
        DomNode::Element {
            id,
            attrs,
            children,
            ..
        } => {
            for (k, v) in attrs {
                f(t_ms, Some(*id), &format!("dom.attr[{k}]"), v);
            }
            for c in children {
                walk_node(t_ms, c, f);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                walk_node(t_ms, c, f);
            }
        }
        DomNode::Frame { frame, .. } => {
            walk_node(t_ms, &frame.tree, f);
        }
        _ => {}
    }
}

fn scan_str_pii(t_ms: u64, node_id: Option<u32>, location: &str, text: &str, out: &mut Vec<PiiFinding>) {
    let start = out.len();
    for view in normalize::views(text) {
        scan_view_pii(t_ms, node_id, location, &view, out);
    }
    // One finding per distinct match, whichever views revealed it.
    let mut seen = HashSet::new();
    let mut i = start;
    while i < out.len() {
        if seen.insert((out[i].kind, out[i].preview.clone())) {
            i += 1;
        } else {
            out.remove(i);
        }
    }
}

fn scan_view_pii(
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
