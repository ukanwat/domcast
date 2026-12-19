//! Style rules that can never match in the recording.
//!
//! A recording knows every DOM state it can show. A compound selector that requires a class,
//! id or attribute (outside any functional pseudo-class like `:not()`) can only match an element
//! that has it; if no element has it at any recorded time, the selector never matches in the
//! replay, and a rule whose every selector is like that has no effect. Dropping it leaves every
//! replayed frame the same. Names are compared ASCII case-insensitively (quirks-mode documents
//! match classes that way), and what the player adds at replay counts as present: `dc-*`
//! classes (`:hover` etc.), `data-dc-*` attributes and `open`.
//!
//! A file with CSSOM index edits (`css` events `insert`/`delete`, which address rules by
//! position) is left as is: dropping a rule would shift the positions they name.

use domcast_format::{CssOp, DcastDocument, DomNode, EventPayload, SheetTexts};
use std::collections::HashSet;

/// Every class, id and attribute name present at any recorded time (lowercase).
#[derive(Debug, Default)]
pub struct Present {
    classes: HashSet<String>,
    ids: HashSet<String>,
    attrs: HashSet<String>,
}

impl Present {
    pub fn of(doc: &DcastDocument) -> Self {
        let mut p = Present::default();
        for ev in &doc.events {
            match &ev.payload {
                EventPayload::Kf(kf) => p.node(&kf.frame.tree),
                EventPayload::Mut(m) => {
                    for a in &m.add {
                        p.node(&a.n);
                    }
                    for (_, name, val) in &m.attr {
                        p.attr(name, val.as_deref().unwrap_or(""));
                    }
                }
                _ => {}
            }
        }
        p
    }

    fn attr(&mut self, name: &str, val: &str) {
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "class" => self.classes.extend(val.split_ascii_whitespace().map(|c| c.to_ascii_lowercase())),
            "id" => {
                self.ids.insert(val.to_ascii_lowercase());
            }
            _ => {}
        }
        self.attrs.insert(name);
    }

    fn node(&mut self, n: &DomNode) {
        match n {
            DomNode::Element { attrs, children, .. } => {
                for (k, v) in attrs {
                    self.attr(k, v);
                }
                children.iter().for_each(|c| self.node(c));
            }
            DomNode::ShadowRoot { children, .. } => children.iter().for_each(|c| self.node(c)),
            DomNode::Frame { frame, .. } => self.node(&frame.tree),
            _ => {}
        }
    }

    fn has_class(&self, c: &str) -> bool {
        let c = c.to_ascii_lowercase();
        c.starts_with("dc-") || self.classes.contains(&c)
    }

    fn has_id(&self, i: &str) -> bool {
        self.ids.contains(&i.to_ascii_lowercase())
    }

    fn has_attr(&self, a: &str) -> bool {
        let a = a.to_ascii_lowercase();
        a == "open" || a.starts_with("data-dc-") || self.attrs.contains(&a)
    }
}

/// Whether the file addresses rules by position (then nothing is pruned).
pub fn has_index_edits(doc: &DcastDocument) -> bool {
    doc.events
        .iter()
        .any(|e| matches!(&e.payload, EventPayload::Css(c) if matches!(c.op, CssOp::Insert | CssOp::Delete)))
}

/// Drops the never-matching rules of every stylesheet text in `doc`; returns how many.
pub fn prune_unmatched_rules_in_doc(doc: &mut DcastDocument) -> usize {
    if has_index_edits(doc) {
        return 0;
    }
    let present = Present::of(doc);
    let mut n = 0;
    let mut texts = SheetTexts::default();
    for ev in &mut doc.events {
        texts.visit_event(ev, &mut |css: &mut String| {
            let (out, k) = prune_unmatched_rules(css, &present);
            if k > 0 {
                *css = out;
                n += k;
            }
        });
    }
    n
}

/// Drops the style rules of `css` that can never match given `present`; returns the new text
/// and how many rules were dropped. Everything kept is copied byte for byte.
pub fn prune_unmatched_rules(css: &str, present: &Present) -> (String, usize) {
    let mut out = String::with_capacity(css.len());
    let n = rules(css, present, &mut out);
    (out, n)
}

/// Group at-rules whose block holds style rules that apply as if at top level.
const GROUPS: [&str; 5] = ["media", "supports", "container", "layer", "document"];

fn rules(css: &str, present: &Present, out: &mut String) -> usize {
    let b = css.as_bytes();
    let mut n = 0;
    let mut i = 0;
    while i < b.len() {
        // Whitespace and comments between rules are kept as they are.
        let start = i;
        i = skip_ws_comments(b, i);
        out.push_str(&css[start..i]);
        if i >= b.len() {
            break;
        }
        let Some(open) = scan_to(b, i, b"{;") else {
            out.push_str(&css[i..]);
            break;
        };
        if b[open] == b';' || b[open] == b'}' {
            out.push_str(&css[i..=open.min(b.len() - 1)]);
            i = open + 1;
            continue;
        }
        let close = block_end(b, open);
        let prelude = &css[i..open];
        let body = &css[open + 1..close.min(b.len())];
        let end = (close + 1).min(b.len());
        if let Some(at) = prelude.strip_prefix('@') {
            let name = at.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).next().unwrap_or("").to_ascii_lowercase();
            let name = name.trim_start_matches("-moz-");
            if GROUPS.contains(&name) {
                let mut inner = String::with_capacity(body.len());
                let k = rules(body, present, &mut inner);
                n += k;
                if k > 0 && name != "layer" && inner.trim().is_empty() {
                    // An empty conditional group has no effect (an empty @layer still orders layers).
                } else {
                    out.push_str(prelude);
                    out.push('{');
                    out.push_str(&inner);
                    if close < b.len() {
                        out.push('}');
                    }
                }
            } else {
                out.push_str(&css[i..end]);
            }
        } else if !body.contains('{') && never_matches(prelude, present) {
            n += 1;
        } else {
            out.push_str(&css[i..end]);
        }
        i = end;
    }
    n
}

fn skip_ws_comments(b: &[u8], mut i: usize) -> usize {
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if b.get(i) == Some(&b'/') && b.get(i + 1) == Some(&b'*') {
            i = find(b, i + 2, b"*/").map(|e| e + 2).unwrap_or(b.len());
        } else {
            return i;
        }
    }
}

fn find(b: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    b.get(from..)?.windows(pat.len()).position(|w| w == pat).map(|p| p + from)
}

/// Index of the first of `stops` (or a stray `}`) at nesting depth 0 from `i`, skipping
/// strings, comments, escapes and bracketed parts.
fn scan_to(b: &[u8], mut i: usize, stops: &[u8]) -> Option<usize> {
    let mut depth = 0usize;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            q @ (b'"' | b'\'') => i = skip_string(b, i, q),
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = find(b, i + 2, b"*/").map(|e| e + 1).unwrap_or(b.len());
            }
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            c if depth == 0 && (stops.contains(&c) || c == b'}') => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

fn skip_string(b: &[u8], mut i: usize, q: u8) -> usize {
    i += 1;
    while i < b.len() && b[i] != q {
        if b[i] == b'\\' {
            i += 1;
        }
        i += 1;
    }
    i
}

/// The index of the `}` closing the block opened at `open` (or the end of the text).
fn block_end(b: &[u8], open: usize) -> usize {
    let mut depth = 0usize;
    let mut i = open;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            q @ (b'"' | b'\'') => i = skip_string(b, i, q),
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = find(b, i + 2, b"*/").map(|e| e + 1).unwrap_or(b.len());
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// Whether every selector of the list requires a class, id or attribute nothing has.
fn never_matches(list: &str, present: &Present) -> bool {
    let b = list.as_bytes();
    let mut sels = Vec::new();
    let (mut depth, mut start, mut i) = (0usize, 0, 0);
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            q @ (b'"' | b'\'') => i = skip_string(b, i, q),
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                sels.push(&list[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    sels.push(&list[start..]);
    !sels.is_empty() && sels.iter().all(|s| requires_absent(s, present))
}

/// Whether the complex selector `s` requires (outside functional pseudo-classes) a class, id
/// or attribute that nothing has.
fn requires_absent(s: &str, present: &Present) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            q @ (b'"' | b'\'') => i = skip_string(b, i, q) + 1,
            // `:name(...)`: what's inside may be optional (`:not`, `:is`, `:where`, `:has`...).
            b'(' => {
                let mut depth = 0usize;
                while i < b.len() {
                    match b[i] {
                        b'\\' => i += 1,
                        q @ (b'"' | b'\'') => i = skip_string(b, i, q),
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    i += 1;
                }
                i += 1;
            }
            b'.' | b'#' => {
                let (name, next) = ident(s, i + 1);
                if !name.is_empty() {
                    let absent = if b[i] == b'.' { !present.has_class(&name) } else { !present.has_id(&name) };
                    if absent {
                        return true;
                    }
                }
                i = next;
            }
            b'[' => {
                let j = skip_ws(b, i + 1);
                let (name, next) = ident(s, j);
                let k = skip_ws(b, next);
                // `[ns|attr]` and `[*|attr]` name a namespace: not checked.
                let namespaced = b.get(k) == Some(&b'|') && b.get(k..k + 2) != Some(b"|=");
                if !name.is_empty() && !namespaced && !present.has_attr(&name) {
                    return true;
                }
                // Skip to the closing bracket (values may hold anything).
                let mut j = next;
                while j < b.len() && b[j] != b']' {
                    match b[j] {
                        b'\\' => j += 1,
                        q @ (b'"' | b'\'') => j = skip_string(b, j, q),
                        _ => {}
                    }
                    j += 1;
                }
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    false
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// A CSS identifier at `i` with escapes resolved, and the index after it.
fn ident(s: &str, mut i: usize) -> (String, usize) {
    let b = s.as_bytes();
    let mut out = String::new();
    while i < b.len() {
        let c = b[i];
        if c == b'\\' {
            let hex: String = s[i + 1..].chars().take(6).take_while(|c| c.is_ascii_hexdigit()).collect();
            if !hex.is_empty() {
                out.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('\u{FFFD}'));
                i += 1 + hex.len();
                if b.get(i).is_some_and(|c| c.is_ascii_whitespace()) {
                    i += 1;
                }
            } else if let Some(ch) = s.get(i + 1..).and_then(|r| r.chars().next()) {
                out.push(ch);
                i += 1 + ch.len_utf8();
            } else {
                i += 1;
            }
        } else if c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c >= 0x80 {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    (out, i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn present(classes: &[&str], ids: &[&str], attrs: &[&str]) -> Present {
        Present {
            classes: classes.iter().map(|s| s.to_string()).collect(),
            ids: ids.iter().map(|s| s.to_string()).collect(),
            attrs: attrs.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn drops_only_rules_that_cannot_match() {
        let p = present(&["a", "sm:w-60"], &["main"], &["class", "id", "data-x"]);
        let css = "/*c*/.a{color:red}.gone{color:blue}\n.a .gone, .gone2{x:1}.a,.gone{x:2}#main{x:3}#nope{x:4}\
                   .sm\\:w-60{w:1}[data-x]{x:5}[data-y=\"}\"]{x:6}div{x:7}.a:not(.gone){x:8}.x:is(.a){x:9}\
                   .dc-hover.a{x:10}@media (min-width:1px){.gone{x:11}}@media print{.a{x:12}.gone{y:1}}\
                   @keyframes k{from{opacity:0}}@layer l{.gone{x:13}}.a{.gone{x:14}}";
        let (out, n) = prune_unmatched_rules(css, &p);
        assert_eq!(
            out,
            "/*c*/.a{color:red}\n.a,.gone{x:2}#main{x:3}\
             .sm\\:w-60{w:1}[data-x]{x:5}div{x:7}.a:not(.gone){x:8}\
             .dc-hover.a{x:10}@media print{.a{x:12}}\
             @keyframes k{from{opacity:0}}@layer l{}.a{.gone{x:14}}"
        );
        assert_eq!(n, 8);
    }

    #[test]
    fn keeps_text_without_dead_rules_byte_for_byte() {
        let p = present(&["a"], &[], &["class"]);
        let css = "  .a { color : red }  /* tail */ @import url(x.css); .a::before{content:\"{\"}";
        assert_eq!(prune_unmatched_rules(css, &p), (css.to_string(), 0));
    }
}
