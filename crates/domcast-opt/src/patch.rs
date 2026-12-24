use crate::fields::Ids;
use crate::insert::{Position, insert_html};
use crate::normalize;
use crate::secrets::{MIN_CHARS, Said, Secrets, each_text};
use crate::rewrite::{Eval, Hit, Key, RewriteWalk, Rewriter, Scope, ScopeWalk, in_range, rewrite_timeline};
use crate::strings::{
    bytes_to_text, each_archive_string, each_pointer_string, each_said, each_said_everywhere, each_said_note, is_text_mime, rewrite_document_strings, rewrite_event_strings, rewrite_strings,
    rewrite_text_assets, text_to_bytes,
};
use domcast_format::{
    DcastArchive, DcastError, DcastEvent, DcastMeta, FrameSnapshot, PtrEvent, Result, SelectorList,
};
use regex::{Captures, NoExpand, Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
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
        /// Blur matching elements: `filter: blur(…) !important` in their inline style, so every
        /// player and export shows it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        blur: bool,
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
    /// Put an HTML fragment next to or inside every matching element (see `insert.rs`).
    Insert {
        selector: String,
        position: Position,
        html: String,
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

/// What a text redaction leaves where a match was, unless the rule says otherwise.
const PLACEHOLDER: &str = "[REDACTED]";

/// Compiled matcher supporting a literal substring, `re:/pattern/[i]`, or [`PII_PRESET`].
enum TextMatcher {
    Literal(String),
    Regex(Regex),
    Pii,
    /// The matches of a rule, except the listed ones (verification only: [`verify_patched`]).
    Except(Box<TextMatcher>, HashSet<String>),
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
            TextMatcher::Except(..) => !self.spans(text).is_empty(),
        }
    }

    /// The pattern as anchored-DFA source (`(?i)` folded in), for [`Typing`].
    fn dfa_source(spec: &str) -> Option<String> {
        if spec == PII_PRESET {
            return Some([&*EMAIL_RE, &*JWT_RE, &*API_KEY_RE, &*CARD_CANDIDATE_RE].map(|r| format!("(?:{})", r.as_str())).join("|"));
        }
        let rest = spec.strip_prefix("re:/")?;
        let slash = rest.rfind('/')?;
        let (pat, flags) = (&rest[..slash], &rest[slash + 1..]);
        Some(if flags.contains('i') { format!("(?i:{pat})") } else { pat.to_string() })
    }

    /// Whether the rule matches any normalised view of `text` (see [`crate::normalize`]).
    fn matches_normalized(&self, text: &str) -> bool {
        normalize::views(text).iter().any(|v| self.is_match(v))
    }

    /// Every match in any normalised view of `text`.
    fn matches(&self, text: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for v in normalize::views(text) {
            out.extend(self.spans(&v).into_iter().map(|r| v[r].to_string()).filter(|m| !m.is_empty()));
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Where the rule matches in `text` as it is.
    fn spans(&self, text: &str) -> Vec<std::ops::Range<usize>> {
        match self {
            TextMatcher::Literal(lit) if lit.is_empty() => Vec::new(),
            TextMatcher::Literal(lit) => text.match_indices(lit.as_str()).map(|(i, m)| i..i + m.len()).collect(),
            TextMatcher::Regex(re) => re.find_iter(text).map(|m| m.range()).collect(),
            TextMatcher::Pii => [&*EMAIL_RE, &*JWT_RE, &*API_KEY_RE]
                .into_iter()
                .flat_map(|re| re.find_iter(text))
                .chain(CARD_CANDIDATE_RE.find_iter(text).filter(|m| is_card_number(m.as_str())))
                .map(|m| m.range())
                .collect(),
            TextMatcher::Except(rule, except) => {
                let mut spans = rule.spans(text);
                spans.retain(|r| !r.is_empty() && !except.contains(&text[r.clone()]));
                spans
            }
        }
    }

    /// This rule without the matches that `texts` hold.
    fn except(self, texts: &[&str]) -> Self {
        let except: HashSet<String> = texts.iter().flat_map(|t| self.matches(t)).collect();
        if except.is_empty() { self } else { TextMatcher::Except(Box::new(self), except) }
    }

    /// Whether `text` has a match by itself, an excepted one too.
    fn matches_alone(&self, text: &str) -> bool {
        match self {
            TextMatcher::Except(rule, _) => rule.matches_normalized(text),
            _ => self.matches_normalized(text),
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
            TextMatcher::Except(..) => unreachable!("only verification excepts matches"),
        }
    }
}

/// How a live text rule judges a form value while it is being typed. A pattern can only judge a
/// whole string, but a typed value reaches the stream one state at a time: `S3CR` before
/// `S3CRET-1`. So live, a value is masked whole when it contains a match *or could still become
/// one*: some suffix of it is the start of a match. That is decidable when the value is sent,
/// so no prefix of a secret ever reaches a viewer.
enum Typing {
    Literal(String),
    /// Anchored lazy DFA of the pattern: a run from some position that is still alive at the
    /// end of the value is a match in progress.
    Dfa(Box<regex_automata::hybrid::dfa::DFA>),
    /// The pattern has no DFA (Unicode classes, too large): every typed value is masked.
    Any,
}

/// Longest tail of a value checked for a match in progress (a secret is not expected to be
/// longer; complete matches anywhere in the value are the text rule's own business).
const TYPING_LOOKBACK: usize = 1024;

impl Typing {
    fn compile(spec: &str) -> Self {
        use regex_automata::hybrid::dfa::DFA;
        use regex_automata::util::syntax;
        let Some(src) = TextMatcher::dfa_source(spec) else {
            return Typing::Literal(spec.to_string());
        };
        DFA::builder()
            .syntax(syntax::Config::new().unicode(false).utf8(false))
            .build(&src)
            .map(|d| Typing::Dfa(Box::new(d)))
            .unwrap_or(Typing::Any)
    }

    /// The value's tail holds a match or the start of one. When unsure (the lazy DFA gives
    /// up), it says yes: over-masking is acceptable, a leak is not.
    fn may_hold_match(&self, value: &str) -> bool {
        use regex_automata::{Anchored, Input};
        if value.is_empty() {
            return false;
        }
        let from = value.len().saturating_sub(TYPING_LOOKBACK);
        match self {
            Typing::Any => true,
            Typing::Literal(lit) => {
                !lit.is_empty()
                    && (value[value.floor_char_boundary(from)..].contains(lit.as_str())
                        || (from..value.len()).any(|i| value.is_char_boundary(i) && lit.starts_with(&value[i..])))
            }
            Typing::Dfa(dfa) => {
                let mut cache = dfa.create_cache();
                let bytes = value.as_bytes();
                (from..bytes.len()).any(|i| {
                    let input = Input::new(bytes).range(i..).anchored(Anchored::Yes);
                    let Ok(mut st) = dfa.start_state_forward(&mut cache, &input) else { return true };
                    for &b in &bytes[i..] {
                        st = match dfa.next_state(&mut cache, st, b) {
                            Ok(s) => s,
                            Err(_) => return true,
                        };
                        if st.is_match() {
                            return true;
                        }
                        if st.is_dead() || st.is_quit() {
                            return false;
                        }
                    }
                    // Alive at the end: a match ending here, or one in progress.
                    true
                })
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
            blur: false,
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
    archive.drop_unreferenced()?;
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

    for op in &spec.ops {
        let doc = &mut archive.doc;
        let count = match op {
            PatchOp::Replace {
                pattern,
                with,
                selector,
                range,
            } => {
                let matcher = TextMatcher::compile(pattern)?;
                replace_text(archive, &matcher, with, selector.as_deref(), *range)?
            }
            PatchOp::Redact {
                selector,
                pattern,
                placeholder,
                blur_class,
                blur,
                range,
            } => {
                let mut count = 0usize;
                if let Some(sel) = selector {
                    let scope = Scope::of_selector(doc, SelectorList::parse(sel)?, *range);
                    let mut rw = RedactRw {
                        placeholder: placeholder.as_deref().unwrap_or("••••-••••"),
                        blur_class: blur_class.as_deref(),
                        blur: *blur,
                    };
                    // Redaction is permanent: a node that matched is erased everywhere its
                    // content appears in the file, not only inside the range.
                    rewrite_timeline(doc, &scope, &mut rw, *range, true);
                    count += scope.matched_count();
                }
                if let Some(pat) = pattern {
                    let matcher = TextMatcher::compile(pat)?;
                    let ph = placeholder.as_deref().unwrap_or(PLACEHOLDER);
                    count += replace_text(archive, &matcher, ph, None, *range)?;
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
            PatchOp::Insert { selector, position, html, range } => insert_html(doc, selector, *position, html, *range)?,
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
/// a selector, in every other string the recording carries ([`replace_everywhere`]).
fn replace_text(
    archive: &mut DcastArchive,
    matcher: &TextMatcher,
    with: &str,
    selector: Option<&str>,
    range: Option<[u64; 2]>,
) -> Result<usize> {
    let doc = &mut archive.doc;
    let scope = match selector {
        Some(s) => Scope::of_selector(doc, SelectorList::parse(s)?, range),
        None => Scope::All,
    };
    let found = Found::find(&mut doc.events, &scope, matcher, with == PLACEHOLDER, range);
    let mut rw = ReplaceRw {
        matcher,
        with,
        ids: &found.ids,
        fields: &found.fields,
        mirrors: &found.mirrors,
        secrets: &found.secrets,
        typing: None,
        count: 0,
    };
    rewrite_timeline(doc, &scope, &mut rw, range, false);
    if selector.is_none() {
        replace_everywhere(archive, &mut rw, range)?;
    }
    Ok(rw.count)
}

/// A text rule without a selector, past the DOM fields: every string of the events in its range
/// and, without a range, every string of the whole document (metadata, asset provenance,
/// annotations, ...) and the bytes of every text asset (see `strings.rs`). Copies of the starts
/// of what it matched go from every one of those strings that is text ([`Said`]).
fn replace_everywhere(archive: &mut DcastArchive, rw: &mut ReplaceRw, range: Option<[u64; 2]>) -> Result<()> {
    if range.is_none() {
        rewrite_document_strings(&mut archive.doc, &mut |s| rw.apply(s))?;
        rewrite_text_assets(archive, &mut |s| rw.apply(s))?;
        if !rw.secrets.is_empty() {
            each_said_everywhere(archive, &mut |s, said| rw.apply_starts(s, said))?;
        }
        return Ok(());
    }
    for ev in archive.doc.events.iter_mut().filter(|e| in_range(e.t, range)) {
        rewrite_event_strings(ev, &mut |s| rw.apply(s))?;
        each_said(ev, &mut |s, said| rw.apply_starts(s, said));
    }
    for a in archive.doc.annotations.iter_mut().filter(|a| in_range(a.t, range)) {
        rewrite_strings(a, &mut |s| rw.apply(s))?;
        each_said_note(a, &mut |s, said| rw.apply_starts(s, said));
    }
    Ok(())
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
    blur: bool,
}

/// The declaration `blur` adds to a matched element's inline style. Inline `!important` wins
/// over every author rule, so the page's own `filter` can't undo it.
const BLUR_CSS: &str = "filter: blur(6px) !important";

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

    fn with_blur_style(style: &str) -> String {
        let style = style.trim();
        if style.contains(BLUR_CSS) {
            style.to_string()
        } else if style.is_empty() {
            BLUR_CSS.to_string()
        } else {
            format!("{}; {BLUR_CSS}", style.trim_end_matches(';'))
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
        if hit.matched && self.blur {
            let cur = attrs.get("style").cloned().unwrap_or_default();
            attrs.insert("style".into(), Self::with_blur_style(&cur));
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
        if hit.matched && self.blur && name.eq_ignore_ascii_case("style") {
            // Removing the style keeps the blur.
            *val = Some(Self::with_blur_style(&blank_css_urls(val.as_deref().unwrap_or(""))));
            return true;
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

    /// Everything a click on a redacted node says about it (label, selector, locator) is its
    /// content, except its role, which a redacted element keeps (see [`LAYOUT_ATTRS`]).
    fn pointer(&mut self, ptr: &mut PtrEvent) {
        let ph = self.placeholder;
        each_pointer_string(ptr, &mut |s| {
            if !s.is_empty() {
                *s = ph.to_string();
            }
        });
    }
}

/// One field of one node: its text, one attribute, or its form value (the `value` attribute
/// and the typed value are one field).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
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

/// What a text rule redacts, found before anything is changed. Verification asks the same
/// question of the finished file ([`residue`]), so the two can't disagree.
///
/// # Principle
///
/// **A field that is secret at any moment is secret at every moment.** A field is a place of the
/// page, not a node: it goes on when the page replaces the node ([`Ids`]). It is secret when
/// 1. its text matches the rule, alone or with the text nodes next to it ([`Scan`]), or
/// 2. it is a mirror of a secret: it holds the start of one ([`Secrets`]), or was set to
///    what a secret form value holds at that moment or a start of it ([`MirrorRw`]; this knows a
///    copy of any length, `j` included, from other text that says `j`).
struct Found {
    ids: Ids,
    /// Secret by what they say themselves (1).
    fields: HashSet<(Key, Field)>,
    /// Secret as mirrors (2).
    mirrors: HashSet<(Key, Field)>,
    secrets: Secrets,
}

impl Found {
    /// `events` are only read (the walk that visits them takes `&mut`).
    fn find(events: &mut [DcastEvent], scope: &Scope, matcher: &TextMatcher, redaction: bool, range: Option<[u64; 2]>) -> Self {
        let mut ids = Ids::default();
        let mut scan = Scan { matcher, redaction, fields: HashSet::new() };
        for ev in events.iter_mut() {
            ids.observe(ev);
            if in_range(ev.t, range) {
                scan.event(ev, scope);
                ids.runs(ev, &mut |run| scan.run(scope, run));
            }
        }
        let fields: HashSet<(Key, Field)> = scan.fields.into_iter().map(|(k, f)| (ids.of(k), f)).collect();
        let mut secrets = Secrets::default();
        if !fields.is_empty() {
            // The values the secret fields held, in order.
            let mut history: BTreeMap<(Key, Field), Vec<String>> = BTreeMap::new();
            let mut see = EachValue(|key, field, v: &str| {
                let f = (ids.of(key), field);
                if fields.contains(&f) {
                    let seen = history.entry(f).or_default();
                    if seen.last().is_none_or(|last| last != v) {
                        seen.push(v.to_string());
                    }
                }
            });
            visit(events, scope, range, &mut see);
            for ((_, field), values) in &history {
                learn(&mut secrets, matcher, *field == Field::Value, values);
            }
        }
        let mut mirrors = HashSet::new();
        if !secrets.is_empty() {
            let mut rw = MirrorRw { matcher, ids: &ids, secrets: Some(&secrets), live: None, now: Moment::default(), found: HashSet::new(), fields: &fields };
            visit(events, scope, range, &mut rw);
            mirrors = rw.found;
        }
        if !fields.is_empty() {
            let mut see = EachValue(|key, field, v: &str| {
                let f = (ids.of(key), field);
                if f.1 == Field::Text && !v.trim().is_empty() && (fields.contains(&f) || mirrors.contains(&f)) {
                    secrets.add_said(v);
                }
            });
            visit(events, scope, range, &mut see);
        }
        Found { ids, fields, mirrors, secrets }
    }
}

/// Hands every value in the range to `rw`, which changes nothing.
fn visit(events: &mut [DcastEvent], scope: &Scope, range: Option<[u64; 2]>, rw: &mut dyn Rewriter) {
    let mut walk = RewriteWalk::default();
    for ev in events.iter_mut().filter(|e| in_range(e.t, range)) {
        walk.event(ev, scope, rw, None);
    }
}

/// Learns the starts of secrets from the values one matching field held, in order. A state counts
/// towards the matches of the nearest matching values before and after it. A typed value starts
/// when the field is empty: what the same input held before that is another value.
fn learn(secrets: &mut Secrets, matcher: &TextMatcher, typed: bool, values: &[String]) {
    for entry in values.split(|v| typed && v.trim().is_empty()) {
        let matches: Vec<Vec<String>> = entry.iter().map(|v| matcher.matches(v)).collect();
        if matches.iter().all(Vec::is_empty) {
            continue;
        }
        let mut before: &[String] = &[];
        let mut toward: Vec<[&[String]; 2]> = Vec::with_capacity(entry.len());
        for m in &matches {
            if !m.is_empty() {
                before = m;
            }
            toward.push([before, &[]]);
        }
        let mut after: &[String] = &[];
        for (i, m) in matches.iter().enumerate().rev() {
            if !m.is_empty() {
                after = m;
            }
            toward[i][1] = after;
        }
        for ((v, m), toward) in entry.iter().zip(&matches).zip(toward) {
            if !m.is_empty() {
                if typed {
                    m.iter().for_each(|m| secrets.add_typed(m));
                }
            } else if typed {
                secrets.add_state(v);
            } else {
                toward.into_iter().flatten().for_each(|m| secrets.add_text(v, m));
            }
        }
    }
}

/// Every (node, field) a rule matches at any moment, by what the field says itself.
struct Scan<'a> {
    matcher: &'a TextMatcher,
    /// The rule leaves [`PLACEHOLDER`]: a text or attribute that shows it matched before the file
    /// was redacted, so its other values are what that redaction left. (Not form values: a live
    /// rule masks those only while they may become a match.)
    redaction: bool,
    fields: HashSet<(Key, Field)>,
}

impl Scan<'_> {
    /// The values of one event.
    fn event(&mut self, ev: &mut DcastEvent, scope: &Scope) {
        RewriteWalk::default().event(ev, scope, &mut EachValue(|key, field, v: &str| self.see(key, field, v)), None);
    }

    fn see(&mut self, key: Key, field: Field, v: &str) {
        let was_redacted = || match &field {
            Field::Value => false,
            Field::Attr(name) if is_layout_attr(name) => false,
            _ => self.redaction && v.contains(PLACEHOLDER),
        };
        if was_redacted() || self.matcher.matches_normalized(v) {
            self.fields.insert((key, field));
        }
    }

    /// Text nodes side by side: a match over several of them is in each one it touches.
    fn run(&mut self, scope: &Scope, run: &[(Key, &str)]) {
        let whole: String = run.iter().map(|(_, t)| *t).collect();
        for m in self.matcher.spans(&whole) {
            let mut at = 0;
            let touched: Vec<&(Key, &str)> = run
                .iter()
                .filter(|(_, t)| {
                    let (from, to) = (at, at + t.len());
                    at = to;
                    from < m.end && to > m.start
                })
                .collect();
            // One that matches by itself is found by itself.
            if touched.iter().any(|(_, t)| self.matcher.matches_alone(t)) {
                continue;
            }
            self.fields.extend(touched.into_iter().filter(|(k, _)| scope.inside(*k)).map(|(k, _)| (*k, Field::Text)));
        }
    }
}

/// Hands every value of every node in scope to `f`, changing nothing.
struct EachValue<F: FnMut(Key, Field, &str)>(F);

impl<F: FnMut(Key, Field, &str)> Rewriter for EachValue<F> {
    fn element(&mut self, hit: Hit, _tag: &str, attrs: &mut BTreeMap<String, String>) -> bool {
        for (k, v) in attrs.iter().filter(|_| hit.inside) {
            (self.0)(hit.key, attr_field(k), v);
        }
        true
    }

    fn text(&mut self, hit: Hit, text: &mut String) {
        if hit.inside {
            (self.0)(hit.key, Field::Text, text);
        }
    }

    fn attr_change(&mut self, hit: Hit, name: &str, val: &mut Option<String>) -> bool {
        if let Some(v) = val.as_ref().filter(|_| hit.inside) {
            (self.0)(hit.key, attr_field(name), v);
        }
        true
    }

    fn input_value(&mut self, hit: Hit, val: &mut Option<String>) {
        if let Some(v) = val.as_ref().filter(|_| hit.inside) {
            (self.0)(hit.key, Field::Value, v);
        }
    }
}

/// What form values hold right now, and what the page was last set to.
#[derive(Default)]
struct Moment {
    /// Secret form values, by field.
    held: HashMap<Key, String>,
    /// The event is a keyframe: it says again what the page shows, it sets nothing.
    restated: bool,
    /// Texts and attributes the last mutation set.
    set: Vec<((Key, Field), String)>,
}

/// Fields that mirror a secret: they hold the start of one, or were set to what a secret form
/// value holds at that moment or a start of it (several keys may share one read; and the page's change and the input's may be recorded in either order).
struct MirrorRw<'a> {
    matcher: &'a TextMatcher,
    ids: &'a Ids,
    fields: &'a HashSet<(Key, Field)>,
    /// The starts found in the whole file. `None` live, where a form value is a secret while it
    /// may still become a match.
    secrets: Option<&'a Secrets>,
    live: Option<&'a Typing>,
    now: Moment,
    found: HashSet<(Key, Field)>,
}

impl MirrorRw<'_> {
    fn see(&mut self, hit: Hit, field: Field, v: &str, set_now: bool) {
        if !hit.inside || v.trim().is_empty() {
            return;
        }
        let set_now = set_now && !self.now.restated;
        let f = (self.ids.of(hit.key), field);
        if matches!(&f.1, Field::Attr(name) if is_layout_attr(name)) || self.fields.contains(&f) {
            return;
        }
        if self.secrets.is_some_and(|s| s.within(v)) || set_now && self.now.held.values().any(|h| h.starts_with(v)) {
            self.found.insert(f);
        } else if set_now {
            self.now.set.push((f, v.to_string()));
        }
    }

    fn form_value(&mut self, hit: Hit, v: &str) {
        let k = self.ids.of(hit.key);
        let secret = match (self.secrets, self.live) {
            (Some(s), _) => self.fields.contains(&(k, Field::Value)) && (s.is_state(v) || self.matcher.matches_normalized(v)),
            (_, Some(typing)) => self.fields.contains(&(k, Field::Value)) || typing.may_hold_match(v),
            _ => false,
        };
        if !hit.inside || !secret || v.trim().is_empty() {
            self.now.held.remove(&k);
            return;
        }
        self.found.extend(self.now.set.iter().filter(|(_, s)| v.starts_with(s.as_str())).map(|(f, _)| f.clone()));
        self.now.held.insert(k, v.to_string());
    }
}

impl Rewriter for MirrorRw<'_> {
    fn batch(&mut self, keyframe: bool) {
        self.now.restated = keyframe;
        self.now.set.clear();
        if keyframe {
            // Its form values follow (or it is another page).
            self.now.held.clear();
        }
    }

    fn element(&mut self, hit: Hit, _tag: &str, attrs: &mut BTreeMap<String, String>) -> bool {
        for (k, v) in attrs.iter() {
            if attr_field(k) == Field::Value {
                self.form_value(hit, v);
            }
            self.see(hit, attr_field(k), v, true);
        }
        true
    }

    fn text(&mut self, hit: Hit, text: &mut String) {
        self.see(hit, Field::Text, text, true);
    }

    fn attr_change(&mut self, hit: Hit, name: &str, val: &mut Option<String>) -> bool {
        if let Some(v) = val {
            if attr_field(name) == Field::Value {
                self.form_value(hit, v);
            }
            self.see(hit, attr_field(name), v, true);
        }
        true
    }

    fn input_value(&mut self, hit: Hit, val: &mut Option<String>) {
        if let Some(v) = val {
            self.form_value(hit, v);
            self.see(hit, Field::Value, v, false);
        }
    }
}

/// Rewrites what [`Found`] found. A secret field is rewritten at every moment: where a value
/// contains the match literally (in a mirror, also the start of a secret), that is replaced,
/// keeping its context; any other value of the field (a keystroke prefix, an encoded copy, an
/// earlier version) is replaced whole. Strings outside the DOM are rewritten the same way when they match.
struct ReplaceRw<'a> {
    matcher: &'a TextMatcher,
    with: &'a str,
    ids: &'a Ids,
    fields: &'a HashSet<(Key, Field)>,
    mirrors: &'a HashSet<(Key, Field)>,
    secrets: &'a Secrets,
    /// Live only: form values that may hold a match are masked whole (see [`Typing`]).
    typing: Option<&'a Typing>,
    count: usize,
}

impl ReplaceRw<'_> {
    fn rewrite(&mut self, s: &mut String, starts: bool) {
        if s.trim().is_empty() || s == self.with {
            return;
        }
        let (mut out, mut n) = self.matcher.replace_in(s, self.with);
        if starts && !self.secrets.is_empty() {
            let (o, k) = self.secrets.replace_in(&out, self.with);
            (out, n) = (o, n + k);
        }
        // A value that shows the placeholder already was redacted in place before.
        let in_place = n > 0 || (self.with == PLACEHOLDER && s.contains(PLACEHOLDER));
        if in_place && !self.matcher.matches_normalized(&out) && !self.secrets.within(&out) {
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
            self.rewrite(s, false);
        }
    }

    /// A string that is not a DOM field and is text: what a secret field said, and the starts of
    /// secrets in it.
    fn apply_starts(&mut self, s: &mut String, said: Said) {
        if said == Said::Text && s != self.with && !s.trim().is_empty() && self.secrets.repeats(s) {
            *s = self.with.to_string();
            self.count += 1;
            return;
        }
        if s.chars().count() >= MIN_CHARS && !self.secrets.is_empty() {
            each_text(s, said, &mut |part| {
                if self.secrets.within(part) {
                    self.rewrite(part, true);
                }
            });
        }
    }

    fn field(&mut self, hit: Hit, field: Field, s: &mut String) {
        if !hit.inside {
            return;
        }
        let style = matches!(&field, Field::Attr(n) if n.eq_ignore_ascii_case("style"));
        let form = field == Field::Value;
        let f = (self.ids.of(hit.key), field);
        if self.fields.contains(&f) {
            self.rewrite(s, false);
        } else if self.mirrors.contains(&f) {
            self.rewrite(s, true);
        } else if form && s != self.with && self.typing.is_some_and(|t| t.may_hold_match(s)) {
            *s = self.with.to_string();
            self.count += 1;
        } else if style {
            self.apply_starts(s, Said::Css);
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
        each_pointer_string(ptr, &mut |s| self.apply(s));
    }

    fn frame(&mut self, hit: Hit, frame: &mut FrameSnapshot) {
        if hit.inside {
            self.apply_starts(&mut frame.url, Said::Text);
            self.apply_starts(&mut frame.title, Said::Text);
            frame.sheets.iter_mut().for_each(|s| self.apply_starts(&mut s.css, Said::Css));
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
    Redact { placeholder: String, blur_class: Option<String>, blur: bool },
    Text(Box<LiveText>),
    Remove,
    Set { attr: String, value: Option<String> },
}

/// A text rule on a stream: [`Found`] as far as it is known.
struct LiveText {
    matcher: TextMatcher,
    typing: Typing,
    with: String,
    ids: Ids,
    fields: HashSet<(Key, Field)>,
    now: Moment,
}

impl LiveText {
    /// Adds the fields `ev` shows to be secret.
    fn observe(&mut self, ev: &mut DcastEvent, scope: &Scope, in_range: bool) {
        self.ids.observe(ev);
        if self.ids.joined() {
            let ids = &self.ids;
            self.fields = self.fields.drain().map(|(k, f)| (ids.of(k), f)).collect();
        }
        if !in_range {
            return;
        }
        let mut scan = Scan { matcher: &self.matcher, redaction: self.with == PLACEHOLDER, fields: HashSet::new() };
        scan.event(ev, scope);
        self.ids.runs(ev, &mut |run| scan.run(scope, run));
        let ids = &self.ids;
        self.fields.extend(scan.fields.into_iter().map(|(k, f)| (ids.of(k), f)));
        let now = std::mem::take(&mut self.now);
        let mut mirrors = MirrorRw { matcher: &self.matcher, ids, fields: &self.fields, secrets: None, live: Some(&self.typing), now, found: HashSet::new() };
        RewriteWalk::default().event(ev, scope, &mut mirrors, None);
        let MirrorRw { now, found, .. } = mirrors;
        self.now = now;
        self.fields.extend(found);
    }

    fn rewriter(&self) -> ReplaceRw<'_> {
        // (A mirror is in `fields` here; the starts of a secret are only known afterwards.)
        static NONE: LazyLock<(HashSet<(Key, Field)>, Secrets)> = LazyLock::new(Default::default);
        let (mirrors, secrets) = &*NONE;
        ReplaceRw { matcher: &self.matcher, with: &self.with, ids: &self.ids, fields: &self.fields, mirrors, secrets, typing: Some(&self.typing), count: 0 }
    }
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
            let kind = LiveKind::Text(Box::new(LiveText {
                matcher: TextMatcher::compile(pattern)?,
                typing: Typing::compile(pattern),
                with: with.to_string(),
                ids: Ids::default(),
                fields: HashSet::new(),
                now: Moment::default(),
            }));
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
                PatchOp::Redact { selector, pattern, placeholder, blur_class, blur, range } => {
                    if let Some(sel) = selector {
                        let kind = LiveKind::Redact {
                            placeholder: placeholder.clone().unwrap_or_else(|| "••••-••••".into()),
                            blur_class: blur_class.clone(),
                            blur: *blur,
                        };
                        ops.push(selector_op(kind, sel, *range, true)?);
                    }
                    if let Some(pat) = pattern {
                        ops.push(text_op(pat, placeholder.as_deref().unwrap_or(PLACEHOLDER), None, *range)?);
                    }
                }
                PatchOp::Remove { selector, range } => ops.push(selector_op(LiveKind::Remove, selector, *range, false)?),
                PatchOp::Set { selector, attr, value, range } => ops.push(selector_op(
                    LiveKind::Set { attr: attr.clone(), value: value.clone() },
                    selector,
                    *range,
                    false,
                )?),
                PatchOp::Insert { .. } => {
                    return Err(DcastError::InvalidInsert("`insert` changes a finished recording (domcast patch), not one being made".into()));
                }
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
            if let (LiveKind::Text(text), true, None) = (&op.kind, op.outside_dom, op.range) {
                let _ = rewrite_strings(meta, &mut |s| text.rewriter().apply(s));
            }
        }
    }

    /// Applies the text ops without a selector or range to the bytes of an asset the stream
    /// sends, if it is text (`patch` rewrites the same assets in a file). Returns the bytes to
    /// send.
    pub fn apply_asset(&mut self, mime: &str, bytes: &[u8]) -> Vec<u8> {
        if !is_text_mime(mime) {
            return bytes.to_vec();
        }
        let (mut text, utf8) = bytes_to_text(bytes);
        let before = text.clone();
        for op in &mut self.ops {
            if let (LiveKind::Text(rule), true, None) = (&op.kind, op.outside_dom, op.range) {
                rule.rewriter().apply(&mut text);
            }
        }
        if text == before { bytes.to_vec() } else { text_to_bytes(&text, utf8) }
    }
}

impl LiveOp {
    fn apply(&mut self, ev: &mut DcastEvent) -> bool {
        // Pass 1: the scope after this event (the state it leads to, with every ancestor).
        if let Some(w) = self.walk.as_mut() {
            w.observe(ev);
        }
        let (scope, orig) = match &self.walk {
            Some(w) => (&w.scope, w.dom.as_ref()),
            None => (&self.all, None),
        };
        let now = in_range(ev.t, self.range);
        if let LiveKind::Text(text) = &mut self.kind {
            text.observe(ev, scope, now);
        }
        if !self.all_time && !now {
            return true;
        }
        // Pass 2: the event, rewritten.
        match &mut self.kind {
            LiveKind::Redact { placeholder, blur_class, blur } => {
                let mut rw = RedactRw { placeholder, blur_class: blur_class.as_deref(), blur: *blur };
                self.rewrite.event(ev, scope, &mut rw, orig)
            }
            LiveKind::Remove => self.rewrite.event(ev, scope, &mut RemoveRw, orig),
            LiveKind::Set { attr, value } => {
                let mut rw = SetRw { attr, value: value.as_deref() };
                self.rewrite.event(ev, scope, &mut rw, orig)
            }
            LiveKind::Text(text) => {
                // `observe` added the fields this event shows to be secret; every field that was
                // so far is rewritten, and form values that may be a match being typed.
                let mut rw = text.rewriter();
                let mut keep = self.rewrite.event(ev, scope, &mut rw, orig);
                // Then every other string of the event, as `patch` does for the whole file. An
                // event the rule can't be applied to does not leave the machine.
                if self.outside_dom && rewrite_event_strings(ev, &mut |s| rw.apply(s)).is_err() {
                    keep = false;
                }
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
    /// A field a text rule covers only in part: some of its values are redacted (or match
    /// together with the text next to them) and this one is not.
    Partial,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PiiFinding {
    pub kind: PiiKind,
    pub location: String,
    pub t_ms: u64,
    pub node_id: Option<u32>,
    pub preview: String,
}

/// Scans every string a recording carries (every string of its JSON and the text of every
/// text asset, see `strings.rs`), in every normalised view ([`crate::normalize`]), for residual
/// emails, JWTs, API keys (`sk-`, `ghp_`, `AKIA`), and Luhn-valid credit cards. Every state of
/// the recording is made of these strings, so a clean scan means no state shows one. Then it
/// looks for fields a redaction covered only in part ([`residue`]).
pub fn verify_no_pii(archive: &DcastArchive) -> Vec<PiiFinding> {
    verify_pii(archive, TextMatcher::Pii)
}

/// [`verify_no_pii`] and [`verify_patterns`] for the output of `patch` with `spec` (`patch
/// --verify-no-pii`): no PII is left and no text rule of the run still matches. Text the run
/// itself wrote (a replacement, a placeholder, an attribute value) is what the person asked for,
/// not a residue: a match equal to one in those texts is no finding, so
/// `me@work.com=alex@example.com` passes and any other address still fails.
pub fn verify_patched(archive: &DcastArchive, spec: &PatchSpec) -> Result<Vec<PiiFinding>> {
    let (mut written, mut rules) = (Vec::new(), Vec::new());
    for op in &spec.ops {
        match op {
            PatchOp::Replace { pattern, with, .. } => {
                rules.push(pattern);
                written.push(with.as_str());
            }
            PatchOp::Redact { pattern, placeholder, .. } => {
                rules.extend(pattern);
                written.extend(placeholder.as_deref());
            }
            PatchOp::Set { value, .. } => written.extend(value.as_deref()),
            PatchOp::Insert { html, .. } => written.push(html),
            PatchOp::Remove { .. } => {}
        }
    }
    let rules = rules.into_iter().map(|p| Ok(TextMatcher::compile(p)?.except(&written))).collect::<Result<Vec<_>>>()?;
    let mut findings = verify_pii(archive, TextMatcher::Pii.except(&written));
    findings.extend(verify_matchers(archive, &rules));
    Ok(findings)
}

/// `pii` is [`TextMatcher::Pii`], maybe with exceptions.
fn verify_pii(archive: &DcastArchive, pii: TextMatcher) -> Vec<PiiFinding> {
    let none = HashSet::new();
    let except = if let TextMatcher::Except(_, except) = &pii { except } else { &none };
    let mut findings = Vec::new();
    each_archive_string(archive, &mut |t, node, loc, s| scan_str_pii(t, node, loc, s, except, &mut findings));
    residue(archive, &[pii], &mut findings);
    findings
}

/// What redaction would still have to rewrite in fields no value of which matches by itself (those
/// are reported string by string): it asks [`Found`], as `patch` does. In a redacted file that is
/// a field that shows the placeholder at one moment and something else at another, such as the
/// keystrokes left in an element that mirrors an input. One finding per field.
fn residue(archive: &DcastArchive, matchers: &[TextMatcher], out: &mut Vec<PiiFinding>) {
    let mut events = archive.doc.events.clone();
    let mut reported = HashSet::new();
    for matcher in matchers {
        let found = Found::find(&mut events, &Scope::All, matcher, true, None);
        let mut direct = HashSet::new();
        // The first value of each secret field that is not redacted.
        let mut left: BTreeMap<(Key, Field), PiiFinding> = BTreeMap::new();
        for (i, ev) in events.iter_mut().enumerate() {
            let (t_ms, code) = (ev.t, ev.code().to_string());
            let mut see = EachValue(|key, field, v: &str| {
                let f = (found.ids.of(key), field);
                if v.trim().is_empty() || v.contains(PLACEHOLDER) || !(found.fields.contains(&f) || found.mirrors.contains(&f)) {
                    return;
                }
                if matcher.matches_normalized(v) {
                    direct.insert(f);
                    return;
                }
                let name = match &f.1 {
                    Field::Text => "text",
                    Field::Attr(name) => name,
                    Field::Value => "value",
                };
                let location = format!("events[{i}].{code} {name}");
                left.entry(f).or_insert_with(|| PiiFinding { kind: PiiKind::Partial, location, t_ms, node_id: Some(key.1), preview: mask_preview(v) });
            });
            RewriteWalk::default().event(ev, &Scope::All, &mut see, None);
        }
        out.extend(left.into_iter().filter(|(f, _)| !direct.contains(f) && reported.insert(f.clone())).map(|(_, finding)| finding));
    }
}

/// Like [`verify_no_pii`], for the `match` values of text rules (`re:/…/`, literals,
/// `preset:pii`): reports every string whose normalised view still matches one of them.
pub fn verify_patterns(archive: &DcastArchive, patterns: &[String]) -> Result<Vec<PiiFinding>> {
    let matchers = patterns.iter().map(|p| TextMatcher::compile(p)).collect::<Result<Vec<_>>>()?;
    Ok(verify_matchers(archive, &matchers))
}

fn verify_matchers(archive: &DcastArchive, matchers: &[TextMatcher]) -> Vec<PiiFinding> {
    let mut findings = Vec::new();
    each_archive_string(archive, &mut |t, node, loc, s| {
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
    residue(archive, matchers, &mut findings);
    findings
}

fn scan_str_pii(t_ms: u64, node_id: Option<u32>, location: &str, text: &str, except: &HashSet<String>, out: &mut Vec<PiiFinding>) {
    let start = out.len();
    for view in normalize::views(text) {
        scan_view_pii(t_ms, node_id, location, &view, except, out);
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
    except: &HashSet<String>,
    out: &mut Vec<PiiFinding>,
) {
    let left = |m: &regex::Match| !except.contains(m.as_str());
    for m in EMAIL_RE.find_iter(text).filter(left) {
        out.push(PiiFinding {
            kind: PiiKind::Email,
            location: location.to_string(),
            t_ms,
            node_id,
            preview: mask_preview(m.as_str()),
        });
    }
    for m in JWT_RE.find_iter(text).filter(left) {
        out.push(PiiFinding {
            kind: PiiKind::Jwt,
            location: location.to_string(),
            t_ms,
            node_id,
            preview: mask_preview(m.as_str()),
        });
    }
    for m in API_KEY_RE.find_iter(text).filter(left) {
        out.push(PiiFinding {
            kind: PiiKind::ApiKey,
            location: location.to_string(),
            t_ms,
            node_id,
            preview: mask_preview(m.as_str()),
        });
    }
    for m in CARD_CANDIDATE_RE.find_iter(text).filter(left) {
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
