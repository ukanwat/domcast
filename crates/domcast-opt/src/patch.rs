use domcast_format::{
    DcastArchive, DcastError, DcastEvent, DcastMeta, DomNode, ElementView, EventPayload,
    FrameSnapshot, Result, SelectorList,
};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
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

/// Compiled matcher supporting either literal substring or `re:/pattern/[i]`.
enum TextMatcher {
    Literal(String),
    Regex(Regex),
}

impl TextMatcher {
    fn compile(spec: &str) -> Result<Self> {
        if let Some(rest) = spec.strip_prefix("re:/") {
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
        }
    }
}

static EMPTY_IDS: BTreeSet<u32> = BTreeSet::new();

fn in_range(t_ms: u64, range: Option<[u64; 2]>) -> bool {
    match range {
        None => true,
        Some([t1, t2]) => t_ms >= t1 && t_ms <= t2,
    }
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
    archive.rebuild_asset_offsets()?;
    Ok(PatchReport {
        applied: true,
        ..report
    })
}

fn apply_patch_inner(archive: &mut DcastArchive, spec: &PatchSpec) -> Result<PatchReport> {
    let mut op_matches = Vec::with_capacity(spec.ops.len());
    let mut total_matches = 0usize;

    for op in &spec.ops {
        let count = match op {
            PatchOp::Replace {
                pattern,
                with,
                selector,
                range,
            } => {
                let matcher = TextMatcher::compile(pattern)?;
                let sel = match selector {
                    Some(s) => Some(SelectorList::parse(s)?),
                    None => None,
                };
                apply_replace(archive, &matcher, with, sel.as_ref(), *range)
            }
            PatchOp::Redact {
                selector,
                pattern,
                placeholder,
                blur_class,
                range,
            } => {
                let ph = placeholder.as_deref().unwrap_or("••••-••••");
                let mut count = 0usize;
                if let Some(sel_str) = selector {
                    let sel = SelectorList::parse(sel_str)?;
                    count += apply_redact_selector(archive, &sel, ph, blur_class.as_deref(), *range);
                }
                if let Some(pat) = pattern {
                    let matcher = TextMatcher::compile(pat)?;
                    let pat_ph = placeholder.as_deref().unwrap_or("[REDACTED]");
                    count += apply_replace(archive, &matcher, pat_ph, None, *range);
                }
                count
            }
            PatchOp::Remove { selector, range } => {
                let sel = SelectorList::parse(selector)?;
                apply_remove(archive, &sel, *range)
            }
            PatchOp::Set {
                selector,
                attr,
                value,
                range,
            } => {
                let sel = SelectorList::parse(selector)?;
                apply_set(archive, &sel, attr, value.as_deref(), *range)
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

fn apply_replace(
    archive: &mut DcastArchive,
    matcher: &TextMatcher,
    with: &str,
    selector: Option<&SelectorList>,
    range: Option<[u64; 2]>,
) -> usize {
    let mut count = 0usize;
    let mut scoped_ids = BTreeSet::new();

    // Pre-collect matching node IDs from all keyframes/mutations so range-scoped
    // mutations referencing earlier nodes are still matched accurately.
    if let Some(sel) = selector {
        for ev in &archive.doc.events {
            collect_event_ids(ev, sel, &mut scoped_ids);
        }
    }

    for ev in &mut archive.doc.events {
        if in_range(ev.t, range) {
            count += replace_event(ev, matcher, with, selector.map(|_| &scoped_ids));
        }
    }

    if selector.is_none() && range.is_none() {
        count += replace_in_meta(&mut archive.doc.meta, matcher, with);
    }

    count
}

/// Ids of nodes matching `sel` (and their subtrees) in a keyframe or a mutation's added nodes.
fn collect_event_ids(ev: &DcastEvent, sel: &SelectorList, out: &mut BTreeSet<u32>) {
    match &ev.payload {
        EventPayload::Kf(kf) => {
            collect_matching_subtree_ids(&kf.frame.tree, sel, &mut Vec::new(), false, out);
        }
        EventPayload::Mut(m) => {
            for add in &m.add {
                collect_matching_subtree_ids(&add.n, sel, &mut Vec::new(), false, out);
            }
        }
        _ => {}
    }
}

/// `replace` on one event; `scoped` limits it to those node ids (selector-scoped ops).
fn replace_event(
    ev: &mut DcastEvent,
    matcher: &TextMatcher,
    with: &str,
    scoped: Option<&BTreeSet<u32>>,
) -> usize {
    let mut count = 0usize;
    let scoped_ids = scoped.unwrap_or(&EMPTY_IDS);
    match &mut ev.payload {
        EventPayload::Kf(kf) => {
            if scoped.is_some() {
                count += replace_in_frame_scoped(&mut kf.frame, matcher, with, scoped_ids);
            } else {
                count += replace_in_frame_all(&mut kf.frame, matcher, with);
            }
        }
        EventPayload::Mut(m) => {
            for add in &mut m.add {
                if scoped.is_some() {
                    count += replace_in_node_scoped(&mut add.n, matcher, with, scoped_ids);
                } else {
                    count += replace_in_node_all(&mut add.n, matcher, with);
                }
            }
            for (id, txt) in &mut m.txt {
                if scoped.is_some() && !scoped_ids.contains(id) {
                    continue;
                }
                let (new_t, n) = matcher.replace_in(txt, with);
                if n > 0 {
                    *txt = new_t;
                    count += n;
                }
            }
            for (id, _name, val) in &mut m.attr {
                if scoped.is_some() && !scoped_ids.contains(id) {
                    continue;
                }
                if let Some(v) = val.as_mut() {
                    let (new_v, n) = matcher.replace_in(v, with);
                    if n > 0 {
                        *v = new_v;
                        count += n;
                    }
                }
            }
        }
        EventPayload::Inp(inp) => {
            if scoped.is_some() && !scoped_ids.contains(&inp.id) {
                return 0;
            }
            if let Some(val) = inp.val.as_mut() {
                let (new_v, n) = matcher.replace_in(val, with);
                if n > 0 {
                    *val = new_v;
                    count += n;
                }
            }
        }
        EventPayload::Log(log) if scoped.is_none() => {
            let (new_t, n) = matcher.replace_in(&log.text, with);
            if n > 0 {
                log.text = new_t;
                count += n;
            }
        }
        EventPayload::Net(net) if scoped.is_none() => {
            let (new_u, n) = matcher.replace_in(&net.url, with);
            if n > 0 {
                net.url = new_u;
                count += n;
            }
            if let Some(rb) = net.req_body.as_mut() {
                let (new_b, n) = matcher.replace_in(rb, with);
                if n > 0 {
                    *rb = new_b;
                    count += n;
                }
            }
            if let Some(rb) = net.res_body.as_mut() {
                let (new_b, n) = matcher.replace_in(rb, with);
                if n > 0 {
                    *rb = new_b;
                    count += n;
                }
            }
        }
        // Stylesheet text (`<style>` text is a text node, above).
        EventPayload::Css(c) if scoped.is_none() => {
            for v in [&mut c.css, &mut c.rule].into_iter().flatten() {
                count += replace_in_str(v, matcher, with);
            }
        }
        EventPayload::Mark(mark) if scoped.is_none() => {
            if let Some(lbl) = mark.label.as_mut() {
                let (new_l, n) = matcher.replace_in(lbl, with);
                if n > 0 {
                    *lbl = new_l;
                    count += n;
                }
            }
        }
        _ => {}
    }
    count
}

fn replace_in_meta(meta: &mut DcastMeta, matcher: &TextMatcher, with: &str) -> usize {
    let mut count = 0usize;
    for p in &mut meta.pages {
        let (u, n1) = matcher.replace_in(&p.url, with);
        if n1 > 0 {
            p.url = u;
            count += n1;
        }
        let (t, n2) = matcher.replace_in(&p.title, with);
        if n2 > 0 {
            p.title = t;
            count += n2;
        }
    }
    let (u, n1) = matcher.replace_in(&meta.url, with);
    if n1 > 0 {
        meta.url = u;
        count += n1;
    }
    let (t, n2) = matcher.replace_in(&meta.title, with);
    if n2 > 0 {
        meta.title = t;
        count += n2;
    }
    count
}

fn replace_in_frame_all(frame: &mut FrameSnapshot, matcher: &TextMatcher, with: &str) -> usize {
    let mut count = replace_in_node_all(&mut frame.tree, matcher, with);
    for sheet in &mut frame.sheets {
        count += replace_in_str(&mut sheet.css, matcher, with);
    }
    for inp in &mut frame.inputs {
        if let Some(val) = inp.val.as_mut() {
            let (nv, n) = matcher.replace_in(val, with);
            if n > 0 {
                *val = nv;
                count += n;
            }
        }
    }
    count
}

fn replace_in_str(v: &mut String, matcher: &TextMatcher, with: &str) -> usize {
    let (nv, n) = matcher.replace_in(v, with);
    if n > 0 {
        *v = nv;
    }
    n
}

fn replace_in_node_all(node: &mut DomNode, matcher: &TextMatcher, with: &str) -> usize {
    let mut count = 0usize;
    match node {
        DomNode::Text { text, .. } => {
            let (nt, n) = matcher.replace_in(text, with);
            if n > 0 {
                *text = nt;
                count += n;
            }
        }
        DomNode::Element {
            attrs, children, ..
        } => {
            for v in attrs.values_mut() {
                let (nv, n) = matcher.replace_in(v, with);
                if n > 0 {
                    *v = nv;
                    count += n;
                }
            }
            for c in children {
                count += replace_in_node_all(c, matcher, with);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                count += replace_in_node_all(c, matcher, with);
            }
        }
        DomNode::Frame { frame, .. } => {
            count += replace_in_frame_all(frame, matcher, with);
        }
        _ => {}
    }
    count
}

fn replace_in_frame_scoped(
    frame: &mut FrameSnapshot,
    matcher: &TextMatcher,
    with: &str,
    ids: &BTreeSet<u32>,
) -> usize {
    let mut count = replace_in_node_scoped(&mut frame.tree, matcher, with, ids);
    for inp in &mut frame.inputs {
        if ids.contains(&inp.id)
            && let Some(val) = inp.val.as_mut()
        {
            let (nv, n) = matcher.replace_in(val, with);
            if n > 0 {
                *val = nv;
                count += n;
            }
        }
    }
    count
}

fn replace_in_node_scoped(
    node: &mut DomNode,
    matcher: &TextMatcher,
    with: &str,
    ids: &BTreeSet<u32>,
) -> usize {
    let mut count = 0usize;
    match node {
        DomNode::Text { id, text } => {
            if ids.contains(id) {
                let (nt, n) = matcher.replace_in(text, with);
                if n > 0 {
                    *text = nt;
                    count += n;
                }
            }
        }
        DomNode::Element {
            id,
            attrs,
            children,
            ..
        } => {
            if ids.contains(id) {
                for v in attrs.values_mut() {
                    let (nv, n) = matcher.replace_in(v, with);
                    if n > 0 {
                        *v = nv;
                        count += n;
                    }
                }
            }
            for c in children {
                count += replace_in_node_scoped(c, matcher, with, ids);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                count += replace_in_node_scoped(c, matcher, with, ids);
            }
        }
        DomNode::Frame { frame, .. } => {
            count += replace_in_frame_scoped(frame, matcher, with, ids);
        }
        _ => {}
    }
    count
}

fn apply_redact_selector(
    archive: &mut DcastArchive,
    sel: &SelectorList,
    placeholder: &str,
    blur_class: Option<&str>,
    range: Option<[u64; 2]>,
) -> usize {
    let mut count = 0usize;
    let mut redacted_ids = BTreeSet::new();

    // Pre-collect matching node IDs so range-scoped mut.txt / inp events on existing nodes are redacted.
    for ev in &archive.doc.events {
        collect_event_ids(ev, sel, &mut redacted_ids);
    }

    for ev in &mut archive.doc.events {
        if in_range(ev.t, range) {
            count += redact_event(ev, sel, placeholder, blur_class, &mut redacted_ids);
        }
    }

    count
}

fn redact_event(
    ev: &mut DcastEvent,
    sel: &SelectorList,
    placeholder: &str,
    blur_class: Option<&str>,
    redacted_ids: &mut BTreeSet<u32>,
) -> usize {
    let mut count = 0usize;
    match &mut ev.payload {
        EventPayload::Kf(kf) => {
            count += redact_node_subtree(
                &mut kf.frame.tree,
                sel,
                &mut Vec::new(),
                false,
                placeholder,
                blur_class,
                redacted_ids,
            );
            for inp in &mut kf.frame.inputs {
                if redacted_ids.contains(&inp.id) && inp.val.is_some() {
                    inp.val = Some(placeholder.to_string());
                }
            }
        }
        EventPayload::Mut(m) => {
            for add in &mut m.add {
                count += redact_node_subtree(
                    &mut add.n,
                    sel,
                    &mut Vec::new(),
                    false,
                    placeholder,
                    blur_class,
                    redacted_ids,
                );
            }
            for (id, txt) in &mut m.txt {
                if redacted_ids.contains(id) {
                    *txt = placeholder.to_string();
                    count += 1;
                }
            }
            for (id, name, val) in &mut m.attr {
                if redacted_ids.contains(id) && name.eq_ignore_ascii_case("value") {
                    *val = Some(placeholder.to_string());
                    count += 1;
                }
            }
        }
        EventPayload::Inp(inp) if redacted_ids.contains(&inp.id) && inp.val.is_some() => {
            inp.val = Some(placeholder.to_string());
            count += 1;
        }
        _ => {}
    }
    count
}

fn redact_node_subtree(
    node: &mut DomNode,
    sel: &SelectorList,
    ancestors: &mut Vec<(String, std::collections::BTreeMap<String, String>)>,
    inside_match: bool,
    placeholder: &str,
    blur_class: Option<&str>,
    redacted_ids: &mut BTreeSet<u32>,
) -> usize {
    let mut count = 0usize;
    match node {
        DomNode::Text { id, text } => {
            if (inside_match || redacted_ids.contains(id)) && !text.trim().is_empty() {
                *text = placeholder.to_string();
                redacted_ids.insert(*id);
            }
        }
        DomNode::Element {
            id,
            tag,
            attrs,
            children,
            ..
        } => {
            let anc_views: Vec<ElementView<'_>> = ancestors
                .iter()
                .rev()
                .map(|(t, a)| ElementView { tag: t, attrs: a })
                .collect();
            let self_matched = sel.matches(ElementView { tag, attrs }, &anc_views);
            // Already known to be matched or inside a match (e.g. from the full document,
            // where this subtree's ancestors are visible).
            let now_inside = inside_match || self_matched || redacted_ids.contains(id);

            if self_matched {
                count += 1;
                redacted_ids.insert(*id);
                if attrs.contains_key("value") {
                    attrs.insert("value".to_string(), placeholder.to_string());
                }
                if let Some(cls) = blur_class {
                    let cur = attrs.get("class").cloned().unwrap_or_default();
                    let tokens: Vec<&str> = cur.split_whitespace().collect();
                    if !tokens.contains(&cls) {
                        let next = if cur.trim().is_empty() {
                            cls.to_string()
                        } else {
                            format!("{} {cls}", cur.trim())
                        };
                        attrs.insert("class".to_string(), next);
                    }
                }
            } else if now_inside {
                redacted_ids.insert(*id);
                if attrs.contains_key("value") {
                    attrs.insert("value".to_string(), placeholder.to_string());
                }
            }

            ancestors.push((tag.clone(), attrs.clone()));
            for c in children {
                count += redact_node_subtree(
                    c,
                    sel,
                    ancestors,
                    now_inside,
                    placeholder,
                    blur_class,
                    redacted_ids,
                );
            }
            ancestors.pop();
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                count += redact_node_subtree(
                    c,
                    sel,
                    ancestors,
                    inside_match,
                    placeholder,
                    blur_class,
                    redacted_ids,
                );
            }
        }
        DomNode::Frame { frame, .. } => {
            count += redact_node_subtree(
                &mut frame.tree,
                sel,
                &mut Vec::new(),
                false,
                placeholder,
                blur_class,
                redacted_ids,
            );
        }
        _ => {}
    }
    count
}

fn collect_matching_subtree_ids(
    node: &DomNode,
    sel: &SelectorList,
    ancestors: &mut Vec<(String, std::collections::BTreeMap<String, String>)>,
    inside_match: bool,
    out: &mut BTreeSet<u32>,
) {
    match node {
        DomNode::Text { id, .. } => {
            if inside_match {
                out.insert(*id);
            }
        }
        DomNode::Element {
            id,
            tag,
            attrs,
            children,
            ..
        } => {
            let anc_views: Vec<ElementView<'_>> = ancestors
                .iter()
                .rev()
                .map(|(t, a)| ElementView { tag: t, attrs: a })
                .collect();
            let now_inside = inside_match || sel.matches(ElementView { tag, attrs }, &anc_views);
            if now_inside {
                out.insert(*id);
            }
            ancestors.push((tag.clone(), attrs.clone()));
            for c in children {
                collect_matching_subtree_ids(c, sel, ancestors, now_inside, out);
            }
            ancestors.pop();
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                collect_matching_subtree_ids(c, sel, ancestors, inside_match, out);
            }
        }
        DomNode::Frame { frame, .. } => {
            collect_matching_subtree_ids(&frame.tree, sel, &mut Vec::new(), false, out);
        }
        _ => {}
    }
}

fn apply_remove(
    archive: &mut DcastArchive,
    sel: &SelectorList,
    range: Option<[u64; 2]>,
) -> usize {
    let mut removed_count = 0usize;
    let mut removed_ids = BTreeSet::new();

    for ev in &mut archive.doc.events {
        if in_range(ev.t, range) {
            remove_event(ev, sel, &mut removed_count, &mut removed_ids);
        }
    }

    // Remove empty mutation & emptied input events in range.
    archive.doc.events.retain(|ev| keep_after_remove(ev, &removed_ids));

    removed_count
}

fn remove_event(
    ev: &mut DcastEvent,
    sel: &SelectorList,
    removed_count: &mut usize,
    removed_ids: &mut BTreeSet<u32>,
) {
    match &mut ev.payload {
        EventPayload::Kf(kf) => {
            let mut root = std::mem::replace(&mut kf.frame.tree, DomNode::element(0, "#doc"));
            if let Some(clean) = remove_matching_nodes(
                root,
                sel,
                &mut Vec::new(),
                removed_count,
                removed_ids,
            ) {
                kf.frame.tree = clean;
            } else {
                root = DomNode::element(0, "#doc");
                kf.frame.tree = root;
            }
            kf.frame.inputs.retain(|inp| !removed_ids.contains(&inp.id));
            kf.frame.top_layer.retain(|tl| !removed_ids.contains(&tl.id));
        }
        EventPayload::Mut(m) => {
            let orig_adds = std::mem::take(&mut m.add);
            for add in orig_adds {
                if let Some(clean) = remove_matching_nodes(
                    add.n,
                    sel,
                    &mut Vec::new(),
                    removed_count,
                    removed_ids,
                ) {
                    m.add.push(domcast_format::MutAdd {
                        p: add.p,
                        prev: add.prev,
                        n: clean,
                    });
                }
            }
            m.txt.retain(|(id, _)| !removed_ids.contains(id));
            m.attr.retain(|(id, _, _)| !removed_ids.contains(id));
        }
        EventPayload::Inp(inp) if removed_ids.contains(&inp.id) => {
            inp.val = None;
            inp.chk = None;
            inp.sel = None;
        }
        _ => {}
    }
}

/// False for a mutation emptied by `remove`, or an input event whose node was removed.
fn keep_after_remove(ev: &DcastEvent, removed_ids: &BTreeSet<u32>) -> bool {
    match &ev.payload {
        EventPayload::Mut(m) => !m.is_empty(),
        EventPayload::Inp(inp) => {
            !removed_ids.contains(&inp.id) || inp.val.is_some() || inp.chk.is_some() || inp.sel.is_some()
        }
        _ => true,
    }
}

fn remove_matching_nodes(
    node: DomNode,
    sel: &SelectorList,
    ancestors: &mut Vec<(String, std::collections::BTreeMap<String, String>)>,
    count: &mut usize,
    removed_ids: &mut BTreeSet<u32>,
) -> Option<DomNode> {
    match node {
        DomNode::Element {
            id,
            tag,
            attrs,
            children,
            ns,
        } => {
            let anc_views: Vec<ElementView<'_>> = ancestors
                .iter()
                .rev()
                .map(|(t, a)| ElementView { tag: t, attrs: a })
                .collect();
            if sel.matches(ElementView { tag: &tag, attrs: &attrs }, &anc_views) {
                *count += 1;
                collect_all_ids(
                    &DomNode::Element {
                        id,
                        tag,
                        attrs,
                        children,
                        ns,
                    },
                    removed_ids,
                );
                return None;
            }
            ancestors.push((tag.clone(), attrs.clone()));
            let clean_children = children
                .into_iter()
                .filter_map(|c| remove_matching_nodes(c, sel, ancestors, count, removed_ids))
                .collect();
            ancestors.pop();
            Some(DomNode::Element {
                id,
                tag,
                attrs,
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
                .filter_map(|c| remove_matching_nodes(c, sel, ancestors, count, removed_ids))
                .collect();
            Some(DomNode::ShadowRoot {
                id,
                mode,
                sheets,
                children: clean_children,
            })
        }
        DomNode::Frame { id, mut frame } => {
            let root = std::mem::replace(&mut frame.tree, DomNode::element(0, "#doc"));
            if let Some(clean) =
                remove_matching_nodes(root, sel, &mut Vec::new(), count, removed_ids)
            {
                frame.tree = clean;
            }
            Some(DomNode::Frame { id, frame })
        }
        other => Some(other),
    }
}

fn collect_all_ids(node: &DomNode, out: &mut BTreeSet<u32>) {
    out.insert(node.id());
    if let Some(children) = node.children() {
        for c in children {
            collect_all_ids(c, out);
        }
    }
}

fn apply_set(
    archive: &mut DcastArchive,
    sel: &SelectorList,
    attr: &str,
    value: Option<&str>,
    range: Option<[u64; 2]>,
) -> usize {
    let mut count = 0usize;
    for ev in &mut archive.doc.events {
        if in_range(ev.t, range) {
            count += set_event(ev, sel, attr, value);
        }
    }
    count
}

fn set_event(ev: &mut DcastEvent, sel: &SelectorList, attr: &str, value: Option<&str>) -> usize {
    let mut count = 0usize;
    match &mut ev.payload {
        EventPayload::Kf(kf) => {
            count += set_attr_in_node(&mut kf.frame.tree, sel, &mut Vec::new(), attr, value);
        }
        EventPayload::Mut(m) => {
            for add in &mut m.add {
                count += set_attr_in_node(&mut add.n, sel, &mut Vec::new(), attr, value);
            }
        }
        _ => {}
    }
    count
}

fn set_attr_in_node(
    node: &mut DomNode,
    sel: &SelectorList,
    ancestors: &mut Vec<(String, std::collections::BTreeMap<String, String>)>,
    attr: &str,
    value: Option<&str>,
) -> usize {
    let mut count = 0usize;
    match node {
        DomNode::Element {
            tag,
            attrs,
            children,
            ..
        } => {
            let anc_views: Vec<ElementView<'_>> = ancestors
                .iter()
                .rev()
                .map(|(t, a)| ElementView { tag: t, attrs: a })
                .collect();
            if sel.matches(ElementView { tag, attrs }, &anc_views) {
                match value {
                    Some(v) => {
                        attrs.insert(attr.to_string(), v.to_string());
                    }
                    None => {
                        attrs.remove(attr);
                    }
                }
                count += 1;
            }
            ancestors.push((tag.clone(), attrs.clone()));
            for c in children {
                count += set_attr_in_node(c, sel, ancestors, attr, value);
            }
            ancestors.pop();
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children {
                count += set_attr_in_node(c, sel, ancestors, attr, value);
            }
        }
        DomNode::Frame { frame, .. } => {
            count += set_attr_in_node(&mut frame.tree, sel, &mut Vec::new(), attr, value);
        }
        _ => {}
    }
    count
}

// ---------------------------------------------------------------------------
// LivePatch: the same rules, applied event by event (live streams)
// ---------------------------------------------------------------------------

enum LiveOp {
    Replace { matcher: TextMatcher, with: String, sel: Option<SelectorList>, range: Option<[u64; 2]>, ids: BTreeSet<u32> },
    RedactSel { sel: SelectorList, placeholder: String, blur_class: Option<String>, range: Option<[u64; 2]>, ids: BTreeSet<u32> },
    RedactMatch { matcher: TextMatcher, placeholder: String, range: Option<[u64; 2]> },
    Remove { sel: SelectorList, range: Option<[u64; 2]>, ids: BTreeSet<u32> },
    Set { sel: SelectorList, attr: String, value: Option<String>, range: Option<[u64; 2]> },
}

/// A [`PatchSpec`] applied to events as they are produced (e.g. before a live stream sends
/// them), with the same results as [`patch`] on the finished recording. Selector matches are
/// remembered across events, as `patch` pre-collects them over the whole file.
pub struct LivePatch {
    ops: Vec<LiveOp>,
}

impl LivePatch {
    pub fn new(spec: &PatchSpec) -> Result<Self> {
        let mut ops = Vec::new();
        for op in &spec.ops {
            match op {
                PatchOp::Replace { pattern, with, selector, range } => ops.push(LiveOp::Replace {
                    matcher: TextMatcher::compile(pattern)?,
                    with: with.clone(),
                    sel: selector.as_deref().map(SelectorList::parse).transpose()?,
                    range: *range,
                    ids: BTreeSet::new(),
                }),
                PatchOp::Redact { selector, pattern, placeholder, blur_class, range } => {
                    if let Some(sel) = selector {
                        ops.push(LiveOp::RedactSel {
                            sel: SelectorList::parse(sel)?,
                            placeholder: placeholder.clone().unwrap_or_else(|| "••••-••••".into()),
                            blur_class: blur_class.clone(),
                            range: *range,
                            ids: BTreeSet::new(),
                        });
                    }
                    if let Some(pat) = pattern {
                        ops.push(LiveOp::RedactMatch {
                            matcher: TextMatcher::compile(pat)?,
                            placeholder: placeholder.clone().unwrap_or_else(|| "[REDACTED]".into()),
                            range: *range,
                        });
                    }
                }
                PatchOp::Remove { selector, range } => ops.push(LiveOp::Remove {
                    sel: SelectorList::parse(selector)?,
                    range: *range,
                    ids: BTreeSet::new(),
                }),
                PatchOp::Set { selector, attr, value, range } => ops.push(LiveOp::Set {
                    sel: SelectorList::parse(selector)?,
                    attr: attr.clone(),
                    value: value.clone(),
                    range: *range,
                }),
            }
        }
        Ok(Self { ops })
    }

    /// Evaluates the selector ops against a full document tree (e.g. the state after the
    /// event about to be applied), so nodes match with all their ancestors visible: a subtree
    /// added under a matching element, or an element that starts matching later, is covered
    /// even though the event alone does not show its ancestors. Matches are only added.
    pub fn observe_state(&mut self, tree: &DomNode) {
        for op in &mut self.ops {
            match op {
                LiveOp::Replace { sel: Some(sel), ids, .. } | LiveOp::RedactSel { sel, ids, .. } => {
                    collect_matching_subtree_ids(tree, sel, &mut Vec::new(), false, ids);
                }
                _ => {}
            }
        }
    }

    /// True if any op needs [`observe_state`](Self::observe_state) to see ancestors.
    pub fn uses_selectors(&self) -> bool {
        self.ops.iter().any(|op| matches!(op, LiveOp::Replace { sel: Some(_), .. } | LiveOp::RedactSel { .. }))
    }

    /// Applies every op to `ev`. Returns false if the event should be dropped (a mutation or
    /// input event emptied by `remove`).
    pub fn apply(&mut self, ev: &mut DcastEvent) -> bool {
        for op in &mut self.ops {
            match op {
                LiveOp::Replace { matcher, with, sel, range, ids } => {
                    if let Some(sel) = sel {
                        collect_event_ids(ev, sel, ids);
                    }
                    if in_range(ev.t, *range) {
                        replace_event(ev, matcher, with, sel.as_ref().map(|_| &*ids));
                    }
                }
                LiveOp::RedactSel { sel, placeholder, blur_class, range, ids } => {
                    collect_event_ids(ev, sel, ids);
                    if in_range(ev.t, *range) {
                        redact_event(ev, sel, placeholder, blur_class.as_deref(), ids);
                    }
                }
                LiveOp::RedactMatch { matcher, placeholder, range } => {
                    if in_range(ev.t, *range) {
                        replace_event(ev, matcher, placeholder, None);
                    }
                }
                LiveOp::Remove { sel, range, ids } => {
                    if in_range(ev.t, *range) {
                        remove_event(ev, sel, &mut 0, ids);
                        if !keep_after_remove(ev, ids) {
                            return false;
                        }
                    }
                }
                LiveOp::Set { sel, attr, value, range } => {
                    if in_range(ev.t, *range) {
                        set_event(ev, sel, attr, value.as_deref());
                    }
                }
            }
        }
        true
    }

    /// Applies the unscoped text replacements to the recording's metadata (page URLs/titles),
    /// as [`patch`] does.
    pub fn apply_meta(&self, meta: &mut DcastMeta) {
        for op in &self.ops {
            match op {
                LiveOp::Replace { matcher, with, sel: None, range: None, .. } => {
                    replace_in_meta(meta, matcher, with);
                }
                LiveOp::RedactMatch { matcher, placeholder, range: None } => {
                    replace_in_meta(meta, matcher, placeholder);
                }
                _ => {}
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

/// Scans every text node, attribute, input value, console log, and network event for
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
            _ => {}
        }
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
        let digits: String = m.as_str().chars().filter(|c| c.is_ascii_digit()).collect();
        if (13..=19).contains(&digits.len()) && luhn_check(&digits) {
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
