//! Semantic diff between two recordings (or two moments of one): which elements were added,
//! removed or changed, which text changed, and which assets and stylesheets differ.
//!
//! # Matching principle
//!
//! Node ids are per recording, so they cannot tell which element in A is "the same" as one in B.
//! The diff aligns the two trees top-down instead, like a keyed reconciler:
//!
//! 1. The two document roots match. For every matched pair, their content children (elements,
//!    non-whitespace text, shadow roots, iframe documents; comments and whitespace-only text are
//!    not content) are aligned in order.
//! 2. **Identity pass:** a longest common subsequence over each child's *identity key*:
//!    elements by `tag + role + identity`, where identity is the first of the `id` attribute,
//!    the test id (`data-testid`/`data-test-id`/`data-test`), or the accessible name
//!    (`aria-label`, `alt`, `placeholder`, `title`, `name`, then the first 80 characters of the
//!    text content); text by its normalised content.
//! 3. **Position pass:** inside each gap the identity pass left, a longest common subsequence
//!    over the *kind key* (`tag + role` for elements, "text" for text). A pair matched here is the
//!    same element whose name, text or attributes changed.
//! 4. Unmatched children are removed (A) or added (B) and reported once at their subtree root.
//!    Matched pairs report changed attributes, form state and text, then recurse.
//!
//! Every change carries a CSS-like path (`html > body > main > li:nth-of-type(3)`, `#id` where
//! the element has one, ` >> ` into a shadow root or iframe document) plus role and name, so it
//! reads the same way `domcast inspect --at` does.
//!
//! Assets are compared by content hash among those the compared states reference (DOM
//! attributes, stylesheets, canvas bitmaps); a removed and an added asset with the same
//! original URL are reported as one changed asset. Stylesheets are compared by content.

use crate::ops::{OpResult, state_at};
use crate::schema::{
    ASSET_URL_PREFIX, ColorScheme, DcastDocument, FrameSnapshot, InputState, Viewport,
};
use crate::state::{VNode, VirtualDom, semantic_role};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Above this many LCS cells for one sibling list, alignment falls back to in-order greedy
/// matching of keys (same result for lists without reordering, bounded memory for huge lists).
const MAX_LCS_CELLS: usize = 4_000_000;
const NAME_CHARS: usize = 80;
const VALUE_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiffSide {
    pub t_ms: u64,
    pub url: String,
    pub title: String,
    pub viewport: Viewport,
    pub color_scheme: ColorScheme,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangeOp {
    Added,
    Removed,
    Changed,
    Text,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DomChange {
    pub op: ChangeOp,
    /// Path in B for added/changed/text, in A for removed.
    pub path: String,
    pub tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b_id: Option<u32>,
    /// Subtree size of an added/removed node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nodes: Option<usize>,
    /// Changed attributes: name -> [before, after] (null = absent).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attrs: BTreeMap<String, [Option<String>; 2]>,
    /// Changed form state (value / checked / selectedIndex): [before, after].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<[Option<InputState>; 2]>,
    /// Text before/after (op = text), or the text of an added/removed text node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<[Option<String>; 2]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetRef {
    pub hash: String,
    pub mime: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AssetDiff {
    pub added: Vec<AssetRef>,
    pub removed: Vec<AssetRef>,
    /// Same original URL, different bytes: [before, after].
    pub changed: Vec<[AssetRef; 2]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetRef {
    pub hash: String,
    pub bytes: usize,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StyleDiff {
    pub added: Vec<SheetRef>,
    pub removed: Vec<SheetRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DiffSummary {
    pub added: usize,
    pub removed: usize,
    pub changed: usize,
    pub text: usize,
    pub assets: usize,
    pub styles: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SemanticDiff {
    pub a: DiffSide,
    pub b: DiffSide,
    pub identical: bool,
    pub summary: DiffSummary,
    pub changes: Vec<DomChange>,
    pub assets: AssetDiff,
    pub styles: StyleDiff,
    /// Set by [`truncate_changes`] when `changes` was cut.
    #[serde(default)]
    pub truncated: bool,
}

/// Diffs the state of `a` at `at_a` with the state of `b` at `at_b` (`None` = final state).
pub fn semantic_diff(
    a: &DcastDocument,
    at_a: Option<u64>,
    b: &DcastDocument,
    at_b: Option<u64>,
) -> OpResult<SemanticDiff> {
    let (ta, da) = state_at(a, at_a)?;
    let (tb, db) = state_at(b, at_b)?;

    let mut changes = Vec::new();
    diff_docs((a, &da), (b, &db), "", &mut changes);

    let assets = diff_assets(a, &referenced_assets(&da), b, &referenced_assets(&db));
    let styles = diff_styles(&da, &db);

    let mut summary = DiffSummary::default();
    for c in &changes {
        match c.op {
            ChangeOp::Added => summary.added += 1,
            ChangeOp::Removed => summary.removed += 1,
            ChangeOp::Changed => summary.changed += 1,
            ChangeOp::Text => summary.text += 1,
        }
    }
    summary.assets = assets.added.len() + assets.removed.len() + assets.changed.len();
    summary.styles = styles.added.len() + styles.removed.len();
    let side = |t_ms, d: &VirtualDom| DiffSide {
        t_ms,
        url: d.url.clone(),
        title: d.title.clone(),
        viewport: d.vp.clone(),
        color_scheme: d.color_scheme,
    };
    let (sa, sb) = (side(ta, &da), side(tb, &db));
    let identical = changes.is_empty()
        && summary.assets == 0
        && summary.styles == 0
        && sa.url == sb.url
        && sa.title == sb.title;
    Ok(SemanticDiff {
        a: sa,
        b: sb,
        identical,
        summary,
        changes,
        assets,
        styles,
        truncated: false,
    })
}

/// Keeps the first `max` DOM changes (summary counts stay complete).
pub fn truncate_changes(diff: &mut SemanticDiff, max: usize) {
    if diff.changes.len() > max {
        diff.changes.truncate(max);
        diff.truncated = true;
    }
}

/// Human-readable rendering of a semantic diff.
pub fn format_semantic_diff(d: &SemanticDiff) -> String {
    let mut out = format!(
        "diff A@{:.2}s -> B@{:.2}s: {} added, {} removed, {} changed, {} text, {} assets, {} stylesheets\n",
        d.a.t_ms as f64 / 1000.0,
        d.b.t_ms as f64 / 1000.0,
        d.summary.added,
        d.summary.removed,
        d.summary.changed,
        d.summary.text,
        d.summary.assets,
        d.summary.styles,
    );
    if d.identical {
        out.push_str("identical\n");
        return out;
    }
    if d.a.url != d.b.url {
        out.push_str(&format!("url: {} -> {}\n", d.a.url, d.b.url));
    }
    if d.a.title != d.b.title {
        out.push_str(&format!("title: {} -> {}\n", d.a.title, d.b.title));
    }
    for c in &d.changes {
        let label = match (&c.role, c.name.is_empty()) {
            (Some(r), false) => format!(" {r} \"{}\"", c.name),
            (Some(r), true) => format!(" {r}"),
            (None, false) => format!(" \"{}\"", c.name),
            (None, true) => String::new(),
        };
        let ids = match (c.a_id, c.b_id) {
            (Some(a), Some(b)) => format!(" [a:n{a} b:n{b}]"),
            (Some(a), None) => format!(" [a:n{a}]"),
            (None, Some(b)) => format!(" [b:n{b}]"),
            (None, None) => String::new(),
        };
        match c.op {
            ChangeOp::Added | ChangeOp::Removed => {
                let sign = if c.op == ChangeOp::Added { '+' } else { '-' };
                let n = c.nodes.unwrap_or(1);
                let size = if n > 1 { format!(" ({n} nodes)") } else { String::new() };
                out.push_str(&format!("{sign} {}{label}{size}{ids}\n", c.path));
            }
            ChangeOp::Changed => {
                out.push_str(&format!("~ {}{label}{ids}\n", c.path));
                for (k, [before, after]) in &c.attrs {
                    out.push_str(&format!("    @{k}: {} -> {}\n", show(before), show(after)));
                }
                if let Some([before, after]) = &c.input {
                    out.push_str(&format!(
                        "    input: {} -> {}\n",
                        show_input(before),
                        show_input(after)
                    ));
                }
            }
            ChangeOp::Text => {
                let [before, after] = c.text.clone().unwrap_or_default();
                out.push_str(&format!("~ {} text: {} -> {}{ids}\n", c.path, show(&before), show(&after)));
            }
        }
    }
    if d.truncated {
        out.push_str("… more changes truncated (raise --max-changes)\n");
    }
    for a in &d.assets.added {
        out.push_str(&format!("+ asset {} {} ({} B){}\n", a.hash, a.mime, a.bytes, url_note(a)));
    }
    for a in &d.assets.removed {
        out.push_str(&format!("- asset {} {} ({} B){}\n", a.hash, a.mime, a.bytes, url_note(a)));
    }
    for [a, b] in &d.assets.changed {
        out.push_str(&format!(
            "~ asset {} -> {} {} ({} B -> {} B){}\n",
            a.hash, b.hash, b.mime, a.bytes, b.bytes, url_note(b)
        ));
    }
    for s in &d.styles.added {
        out.push_str(&format!("+ stylesheet {} ({} B) {}\n", s.hash, s.bytes, s.preview));
    }
    for s in &d.styles.removed {
        out.push_str(&format!("- stylesheet {} ({} B) {}\n", s.hash, s.bytes, s.preview));
    }
    out
}

fn show(v: &Option<String>) -> String {
    match v {
        Some(s) => format!("\"{s}\""),
        None => "(none)".into(),
    }
}

fn show_input(v: &Option<InputState>) -> String {
    match v {
        None => "(none)".into(),
        Some(s) => {
            let mut parts = Vec::new();
            if let Some(val) = &s.val {
                parts.push(format!("value=\"{val}\""));
            }
            if let Some(c) = s.chk {
                parts.push(format!("checked={c}"));
            }
            if let Some(i) = s.sel {
                parts.push(format!("selected={i}"));
            }
            parts.join(" ")
        }
    }
}

fn url_note(a: &AssetRef) -> String {
    a.url.as_ref().map(|u| format!(" {u}")).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Tree alignment
// ---------------------------------------------------------------------------

/// One side's tree: a reconstructed document (the root page or an iframe document).
struct Side<'a> {
    doc: &'a DcastDocument,
    dom: &'a VirtualDom,
    /// Path prefix of this document (empty for the root, `<iframe path> >> ` for frames).
    prefix: &'a str,
}

fn diff_docs(
    (doc_a, a): (&DcastDocument, &VirtualDom),
    (doc_b, b): (&DcastDocument, &VirtualDom),
    prefix: &str,
    out: &mut Vec<DomChange>,
) {
    let sa = Side { doc: doc_a, dom: a, prefix };
    let sb = Side { doc: doc_b, dom: b, prefix };
    diff_pair(&sa, a.root_id, &sb, b.root_id, out);
}

fn diff_pair(a: &Side, ia: u32, b: &Side, ib: u32, out: &mut Vec<DomChange>) {
    let (Some(na), Some(nb)) = (a.dom.nodes.get(&ia), b.dom.nodes.get(&ib)) else {
        return;
    };
    match (na, nb) {
        (VNode::Text { text: ta, .. }, VNode::Text { text: tb, .. }) => {
            if canon(a, &norm_ws(ta)) != canon(b, &norm_ws(tb)) {
                let mut c = change(ChangeOp::Text, b, ib);
                c.a_id = Some(ia);
                c.text = Some([Some(clip(&norm_ws(ta), VALUE_CHARS)), Some(clip(&norm_ws(tb), VALUE_CHARS))]);
                out.push(c);
            }
            return;
        }
        (VNode::Frame { frame: fa, .. }, VNode::Frame { frame: fb, .. }) => {
            let prefix = format!("{} >> ", node_path(b, ib));
            diff_docs((a.doc, &frame_dom(fa)), (b.doc, &frame_dom(fb)), &prefix, out);
            return;
        }
        (VNode::Element { attrs: aa, .. }, VNode::Element { attrs: ab, .. }) => {
            let mut c = change(ChangeOp::Changed, b, ib);
            c.a_id = Some(ia);
            let keys: BTreeSet<&String> = aa.keys().chain(ab.keys()).collect();
            for k in keys {
                let (va, vb) = (aa.get(k), ab.get(k));
                if va.map(|v| canon(a, v)) != vb.map(|v| canon(b, v)) {
                    c.attrs.insert(
                        k.clone(),
                        [va.map(|v| clip(v, VALUE_CHARS)), vb.map(|v| clip(v, VALUE_CHARS))],
                    );
                }
            }
            let (inp_a, inp_b) = (input_of(a.dom, ia), input_of(b.dom, ib));
            if inp_a != inp_b {
                c.input = Some([inp_a, inp_b]);
            }
            if !c.attrs.is_empty() || c.input.is_some() {
                out.push(c);
            }
        }
        _ => {}
    }

    let ca = content_children(a.dom, ia);
    let cb = content_children(b.dom, ib);
    for (x, y) in align(a, &ca, b, &cb) {
        match (x, y) {
            (Some(x), Some(y)) => diff_pair(a, x, b, y, out),
            (Some(x), None) => out.push(subtree_change(ChangeOp::Removed, a, x)),
            (None, Some(y)) => out.push(subtree_change(ChangeOp::Added, b, y)),
            (None, None) => {}
        }
    }
}

/// Aligns two sibling lists: identity pass, then position pass inside each gap. Returns the
/// merged sequence in document order (removed nodes before added ones within a gap).
fn align(a: &Side, ca: &[u32], b: &Side, cb: &[u32]) -> Vec<(Option<u32>, Option<u32>)> {
    let ka: Vec<String> = ca.iter().map(|&n| identity_key(a.dom, n)).collect();
    let kb: Vec<String> = cb.iter().map(|&n| identity_key(b.dom, n)).collect();
    let anchors = lcs(&ka, &kb);

    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    let gap = |i0: usize, i1: usize, j0: usize, j1: usize, out: &mut Vec<_>| {
        let wa: Vec<String> = ca[i0..i1].iter().map(|&n| kind_key(a.dom, n)).collect();
        let wb: Vec<String> = cb[j0..j1].iter().map(|&n| kind_key(b.dom, n)).collect();
        let pairs = lcs(&wa, &wb);
        let (mut x, mut y) = (0usize, 0usize);
        for (pi, pj) in pairs.into_iter().chain(std::iter::once((wa.len(), wb.len()))) {
            while x < pi {
                out.push((Some(ca[i0 + x]), None));
                x += 1;
            }
            while y < pj {
                out.push((None, Some(cb[j0 + y])));
                y += 1;
            }
            if pi < wa.len() && pj < wb.len() {
                out.push((Some(ca[i0 + pi]), Some(cb[j0 + pj])));
                x += 1;
                y += 1;
            }
        }
    };
    for (ai, bj) in anchors {
        gap(i, ai, j, bj, &mut out);
        out.push((Some(ca[ai]), Some(cb[bj])));
        i = ai + 1;
        j = bj + 1;
    }
    gap(i, ca.len(), j, cb.len(), &mut out);
    out
}

/// Longest common subsequence of equal keys, as index pairs in increasing order.
fn lcs(a: &[String], b: &[String]) -> Vec<(usize, usize)> {
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 {
        return Vec::new();
    }
    // Common prefix/suffix first: unchanged lists cost O(n).
    let mut pre = 0;
    while pre < n && pre < m && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < n - pre && suf < m - pre && a[n - 1 - suf] == b[m - 1 - suf] {
        suf += 1;
    }
    let (ia, ib) = (&a[pre..n - suf], &b[pre..m - suf]);
    let mut mid = Vec::new();
    if !ia.is_empty() && !ib.is_empty() {
        if ia.len().saturating_mul(ib.len()) <= MAX_LCS_CELLS {
            let w = ib.len() + 1;
            let mut t = vec![0u32; (ia.len() + 1) * w];
            for x in (0..ia.len()).rev() {
                for y in (0..ib.len()).rev() {
                    t[x * w + y] = if ia[x] == ib[y] {
                        t[(x + 1) * w + y + 1] + 1
                    } else {
                        t[(x + 1) * w + y].max(t[x * w + y + 1])
                    };
                }
            }
            let (mut x, mut y) = (0, 0);
            while x < ia.len() && y < ib.len() {
                if ia[x] == ib[y] {
                    mid.push((pre + x, pre + y));
                    x += 1;
                    y += 1;
                } else if t[(x + 1) * w + y] >= t[x * w + y + 1] {
                    x += 1;
                } else {
                    y += 1;
                }
            }
        } else {
            let mut y = 0;
            for (x, k) in ia.iter().enumerate() {
                if let Some(off) = ib[y..].iter().position(|kb| kb == k) {
                    mid.push((pre + x, pre + y + off));
                    y += off + 1;
                }
            }
        }
    }
    let mut out: Vec<(usize, usize)> = (0..pre).map(|i| (i, i)).collect();
    out.extend(mid);
    out.extend((0..suf).map(|s| (n - suf + s, m - suf + s)));
    out
}

fn content_children(dom: &VirtualDom, id: u32) -> Vec<u32> {
    let Some(children) = dom.nodes.get(&id).and_then(|n| n.children()) else {
        return Vec::new();
    };
    children
        .iter()
        .copied()
        .filter(|c| match dom.nodes.get(c) {
            Some(VNode::Text { text, .. }) => !text.trim().is_empty(),
            Some(VNode::Comment { .. } | VNode::Doctype { .. }) | None => false,
            Some(_) => true,
        })
        .collect()
}

fn kind_key(dom: &VirtualDom, id: u32) -> String {
    match dom.nodes.get(&id) {
        Some(VNode::Text { .. }) => "#t".into(),
        Some(VNode::ShadowRoot { .. }) => "#s".into(),
        Some(VNode::Frame { .. }) => "#f".into(),
        Some(VNode::Element { tag, attrs, .. }) => {
            let lower = tag.to_ascii_lowercase();
            let role = semantic_role(&lower, attrs).unwrap_or("");
            format!("{lower}|{role}")
        }
        _ => String::new(),
    }
}

fn identity_key(dom: &VirtualDom, id: u32) -> String {
    match dom.nodes.get(&id) {
        Some(VNode::Text { text, .. }) => format!("#t|{}", norm_ws(text)),
        Some(VNode::Frame { frame, .. }) => format!("#f|{}", frame.url),
        Some(VNode::Element { attrs, .. }) => {
            let ident = ["id", "data-testid", "data-test-id", "data-test"]
                .iter()
                .find_map(|k| attrs.get(*k).filter(|v| !v.trim().is_empty()))
                .map(|v| format!("#{v}"))
                .unwrap_or_else(|| name_of(dom, id));
            format!("{}|{ident}", kind_key(dom, id))
        }
        _ => kind_key(dom, id),
    }
}

/// Accessible-name approximation used for identity and labels (same sources as `inspect`).
fn name_of(dom: &VirtualDom, id: u32) -> String {
    let Some(VNode::Element { attrs, .. }) = dom.nodes.get(&id) else {
        return String::new();
    };
    for k in ["aria-label", "alt", "placeholder", "title", "name"] {
        if let Some(v) = attrs.get(k)
            && !v.trim().is_empty()
        {
            return clip(&norm_ws(v), NAME_CHARS);
        }
    }
    let mut buf = String::new();
    capped_text(dom, id, &mut buf);
    clip(&norm_ws(&buf), NAME_CHARS)
}

/// Text content, stopping once there is enough for a name.
fn capped_text(dom: &VirtualDom, id: u32, buf: &mut String) {
    if buf.len() > NAME_CHARS * 4 {
        return;
    }
    match dom.nodes.get(&id) {
        Some(VNode::Text { text, .. }) => {
            buf.push(' ');
            buf.push_str(text);
        }
        Some(VNode::Element { tag, children, .. }) => {
            if matches!(tag.to_ascii_lowercase().as_str(), "style" | "script" | "head" | "template") {
                return;
            }
            for &c in children {
                capped_text(dom, c, buf);
            }
        }
        Some(VNode::ShadowRoot { children, .. }) => {
            for &c in children {
                capped_text(dom, c, buf);
            }
        }
        _ => {}
    }
}

fn change(op: ChangeOp, side: &Side, id: u32) -> DomChange {
    let (tag, role, name) = match side.dom.nodes.get(&id) {
        Some(VNode::Element { tag, attrs, .. }) => {
            let lower = tag.to_ascii_lowercase();
            (
                lower.clone(),
                semantic_role(&lower, attrs).map(str::to_string),
                name_of(side.dom, id),
            )
        }
        Some(VNode::Text { .. }) => ("#text".into(), None, String::new()),
        Some(VNode::ShadowRoot { .. }) => ("#shadow-root".into(), None, String::new()),
        Some(VNode::Frame { frame, .. }) => ("#document".into(), None, clip(&frame.url, NAME_CHARS)),
        _ => (String::new(), None, String::new()),
    };
    let (a_id, b_id) = if op == ChangeOp::Removed { (Some(id), None) } else { (None, Some(id)) };
    DomChange {
        op,
        path: node_path(side, id),
        tag,
        role,
        name,
        a_id,
        b_id,
        nodes: None,
        attrs: BTreeMap::new(),
        input: None,
        text: None,
    }
}

fn subtree_change(op: ChangeOp, side: &Side, id: u32) -> DomChange {
    let mut c = change(op, side, id);
    c.nodes = Some(subtree_size(side.dom, id));
    if let Some(VNode::Text { text, .. }) = side.dom.nodes.get(&id) {
        let t = Some(clip(&norm_ws(text), VALUE_CHARS));
        c.text = Some(if op == ChangeOp::Removed { [t, None] } else { [None, t] });
    }
    c
}

fn subtree_size(dom: &VirtualDom, id: u32) -> usize {
    let mut n = 0;
    let mut stack = vec![id];
    while let Some(x) = stack.pop() {
        n += 1;
        if let Some(ch) = dom.nodes.get(&x).and_then(|n| n.children()) {
            stack.extend_from_slice(ch);
        }
    }
    n
}

/// CSS-like path from the document root: `#id` where the element has a plain id, else
/// `tag` with `:nth-of-type(k)` when siblings share the tag; ` >> ` enters a shadow root.
fn node_path(side: &Side, id: u32) -> String {
    let dom = side.dom;
    let mut segs: Vec<String> = Vec::new();
    let mut cur = Some(id);
    while let Some(x) = cur {
        let node = dom.nodes.get(&x);
        let parent = node.and_then(|n| n.parent());
        match node {
            Some(VNode::Element { tag, attrs, .. }) if tag != "#doc" => {
                let lower = tag.to_ascii_lowercase();
                if let Some(idv) = attrs.get("id").filter(|v| is_plain_ident(v)) {
                    segs.push(format!("{lower}#{idv}"));
                } else {
                    segs.push(format!("{lower}{}", nth_of_type(dom, parent, x, &lower)));
                }
            }
            Some(VNode::ShadowRoot { .. }) => segs.push(">>".into()),
            Some(VNode::Text { .. }) => segs.push("#text".into()),
            Some(VNode::Frame { .. }) => segs.push("#document".into()),
            _ => {}
        }
        cur = parent;
    }
    segs.reverse();
    let mut out = side.prefix.to_string();
    let mut sep = "";
    for s in segs {
        if s == ">>" {
            out.push_str(" >> ");
            sep = "";
        } else {
            out.push_str(sep);
            out.push_str(&s);
            sep = " > ";
        }
    }
    out
}

fn nth_of_type(dom: &VirtualDom, parent: Option<u32>, id: u32, lower: &str) -> String {
    let Some(siblings) = parent.and_then(|p| dom.nodes.get(&p)).and_then(|p| p.children()) else {
        return String::new();
    };
    let same: Vec<u32> = siblings
        .iter()
        .copied()
        .filter(|s| {
            matches!(dom.nodes.get(s), Some(VNode::Element { tag, .. }) if tag.eq_ignore_ascii_case(lower))
        })
        .collect();
    if same.len() <= 1 {
        return String::new();
    }
    let k = same.iter().position(|&s| s == id).map(|p| p + 1).unwrap_or(0);
    format!(":nth-of-type({k})")
}

fn is_plain_ident(v: &str) -> bool {
    let mut chars = v.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A value with asset references by original URL where the asset table knows it, so a changed
/// asset is reported once (under assets), not again by every attribute or text that uses it.
fn canon(side: &Side, v: &str) -> String {
    if !v.contains(ASSET_URL_PREFIX) {
        return v.to_string();
    }
    let mut out = String::with_capacity(v.len());
    let mut rest = v;
    while let Some(pos) = rest.find(ASSET_URL_PREFIX) {
        out.push_str(&rest[..pos + ASSET_URL_PREFIX.len()]);
        let tail = &rest[pos + ASSET_URL_PREFIX.len()..];
        let n = tail.chars().take_while(|c| c.is_ascii_hexdigit()).count();
        let hash = &tail[..n];
        match side.doc.assets.get(hash).and_then(|e| e.orig_url.as_deref()) {
            Some(url) => out.push_str(url),
            None => out.push_str(hash),
        }
        rest = &tail[n..];
    }
    out.push_str(rest);
    out
}

fn input_of(dom: &VirtualDom, id: u32) -> Option<InputState> {
    dom.inputs.get(&id).cloned()
}

fn frame_dom(frame: &FrameSnapshot) -> VirtualDom {
    VirtualDom::from_frame(0, frame)
}

fn norm_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
    t.push('…');
    t
}

// ---------------------------------------------------------------------------
// Assets and stylesheets
// ---------------------------------------------------------------------------

/// Asset hashes a state references: DOM attributes, stylesheets and canvas bitmaps, including
/// iframe documents.
pub fn referenced_assets(dom: &VirtualDom) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for node in dom.nodes.values() {
        match node {
            VNode::Element { attrs, .. } => {
                for v in attrs.values() {
                    collect_asset_refs(v, &mut out);
                }
            }
            VNode::Text { text, .. } => {
                if text.contains(ASSET_URL_PREFIX) {
                    collect_asset_refs(text, &mut out);
                }
            }
            VNode::Frame { frame, .. } => out.extend(referenced_assets(&frame_dom(frame))),
            _ => {}
        }
    }
    for s in dom.sheets.values() {
        collect_asset_refs(&s.css, &mut out);
    }
    for (asset, _, _) in dom.canvas_assets.values() {
        out.insert(asset.trim_start_matches(ASSET_URL_PREFIX).to_string());
    }
    out
}

fn collect_asset_refs(s: &str, out: &mut BTreeSet<String>) {
    let mut rest = s;
    while let Some(pos) = rest.find(ASSET_URL_PREFIX) {
        let tail = &rest[pos + ASSET_URL_PREFIX.len()..];
        let hash: String = tail.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        if !hash.is_empty() {
            out.insert(hash.to_ascii_lowercase());
        }
        rest = tail;
    }
}

fn diff_assets(
    a: &DcastDocument,
    ra: &BTreeSet<String>,
    b: &DcastDocument,
    rb: &BTreeSet<String>,
) -> AssetDiff {
    let aref = |doc: &DcastDocument, h: &String| {
        let e = doc.assets.get(h);
        AssetRef {
            hash: h.clone(),
            mime: e.map(|e| e.mime.clone()).unwrap_or_default(),
            bytes: e.map(|e| e.len).unwrap_or(0),
            url: e.and_then(|e| e.orig_url.clone()),
        }
    };
    let mut removed: Vec<AssetRef> = ra.difference(rb).map(|h| aref(a, h)).collect();
    let mut added: Vec<AssetRef> = rb.difference(ra).map(|h| aref(b, h)).collect();
    let mut changed = Vec::new();
    removed.retain(|r| {
        let Some(url) = &r.url else { return true };
        match added.iter().position(|x| x.url.as_ref() == Some(url)) {
            Some(pos) => {
                changed.push([r.clone(), added.remove(pos)]);
                false
            }
            None => true,
        }
    });
    AssetDiff {
        added,
        removed,
        changed,
    }
}

fn diff_styles(a: &VirtualDom, b: &VirtualDom) -> StyleDiff {
    let sheets = |d: &VirtualDom| -> BTreeMap<String, SheetRef> {
        d.sheets
            .values()
            .map(|s| {
                let hash = hex::encode(&Sha256::digest(s.css.as_bytes())[..8]);
                let preview = clip(&norm_ws(&s.css), 60);
                (hash.clone(), SheetRef { hash, bytes: s.css.len(), preview })
            })
            .collect()
    };
    let (sa, sb) = (sheets(a), sheets(b));
    StyleDiff {
        added: sb.iter().filter(|(k, _)| !sa.contains_key(*k)).map(|(_, v)| v.clone()).collect(),
        removed: sa.iter().filter(|(k, _)| !sb.contains_key(*k)).map(|(_, v)| v.clone()).collect(),
    }
}
