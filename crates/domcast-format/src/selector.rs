use crate::codec::{DcastError, Result};
use std::collections::BTreeMap;

/// A lightweight element view used to evaluate CSS selectors against DOM nodes.
pub struct ElementView<'a> {
    pub tag: &'a str,
    pub attrs: &'a BTreeMap<String, String>,
}

/// Parsed CSS selector list (comma-separated).
#[derive(Debug, Clone)]
pub struct SelectorList {
    pub selectors: Vec<ComplexSelector>,
}

#[derive(Debug, Clone)]
pub struct ComplexSelector {
    /// Sequence of `(compound, combinator_before)` from left to right.
    /// First item always has `Combinator::None`.
    pub parts: Vec<(Combinator, CompoundSelector)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    None,
    Descendant,
    Child,
}

#[derive(Debug, Clone, Default)]
pub struct CompoundSelector {
    pub tag: Option<String>, // None or "*" means any tag
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrMatcher>,
}

#[derive(Debug, Clone)]
pub struct AttrMatcher {
    pub name: String,
    pub op: Option<AttrOp>,
    pub value: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttrOp {
    Eq,
    Prefix,
    Suffix,
    Contains,
    Word,
}

/// Which nodes can change whether an element matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchDependency {
    /// Only the element's own tag/attributes and those of its ancestors.
    SelfAndAncestors,
    /// Also its siblings (sibling combinators, structural pseudo-classes).
    Siblings,
    /// Anything in the document (`:has()`, …).
    Document,
}

impl SelectorList {
    /// The dependency scope of this selector list, derived from its parsed form. Every
    /// combinator and compound part is listed here, so a new selector feature cannot be added
    /// without deciding what it depends on.
    pub fn dependency(&self) -> MatchDependency {
        let mut dep = MatchDependency::SelfAndAncestors;
        for complex in &self.selectors {
            for (combinator, compound) in &complex.parts {
                let d = match combinator {
                    Combinator::None | Combinator::Descendant | Combinator::Child => {
                        MatchDependency::SelfAndAncestors
                    }
                };
                // Tag, id, class and attribute tests read only the element itself.
                let CompoundSelector { tag: _, id: _, classes: _, attrs: _ } = compound;
                dep = dep.max(d);
            }
        }
        dep
    }

    pub fn parse(input: &str) -> Result<Self> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(DcastError::InvalidSelector("empty selector".into()));
        }
        let mut selectors = Vec::new();
        for part in split_top_level_commas(trimmed) {
            let s = part.trim();
            if s.is_empty() {
                return Err(DcastError::InvalidSelector(format!(
                    "empty selector item in '{input}'"
                )));
            }
            selectors.push(parse_complex(s)?);
        }
        Ok(Self { selectors })
    }

    /// Matches an element given its ancestor chain (closest parent first, optional).
    pub fn matches(&self, el: ElementView<'_>, ancestors: &[ElementView<'_>]) -> bool {
        self.selectors.iter().any(|s| s.matches(el_ref(&el), ancestors))
    }

    /// Matches a single element ignoring descendant/child combinators (useful for isolated mutation nodes).
    pub fn matches_self(&self, el: ElementView<'_>) -> bool {
        self.selectors.iter().any(|s| {
            s.parts
                .last()
                .map(|(_, c)| c.matches(el_ref(&el)))
                .unwrap_or(false)
        })
    }
}

fn el_ref<'a>(e: &ElementView<'a>) -> ElementView<'a> {
    ElementView {
        tag: e.tag,
        attrs: e.attrs,
    }
}

impl ComplexSelector {
    pub fn matches(&self, el: ElementView<'_>, ancestors: &[ElementView<'_>]) -> bool {
        if self.parts.is_empty() {
            return false;
        }
        let last_idx = self.parts.len() - 1;
        if !self.parts[last_idx].1.matches(el) {
            return false;
        }
        self.match_prefix(last_idx, ancestors)
    }

    fn match_prefix(&self, idx: usize, ancestors: &[ElementView<'_>]) -> bool {
        if idx == 0 {
            return true;
        }
        let combinator = self.parts[idx].0;
        let (_, prev_compound) = &self.parts[idx - 1];
        match combinator {
            Combinator::None => true,
            Combinator::Child => {
                if let Some(parent) = ancestors.first()
                    && prev_compound.matches(el_ref(parent))
                {
                    self.match_prefix(idx - 1, &ancestors[1..])
                } else {
                    false
                }
            }
            Combinator::Descendant => {
                for (i, anc) in ancestors.iter().enumerate() {
                    if prev_compound.matches(el_ref(anc))
                        && self.match_prefix(idx - 1, &ancestors[i + 1..])
                    {
                        return true;
                    }
                }
                false
            }
        }
    }
}

impl CompoundSelector {
    pub fn matches(&self, el: ElementView<'_>) -> bool {
        if let Some(tag) = &self.tag
            && tag != "*"
            && !el.tag.eq_ignore_ascii_case(tag)
        {
            return false;
        }
        if let Some(id) = &self.id {
            match attr_get_ci(el.attrs, "id") {
                Some(v) if v == id => {}
                _ => return false,
            }
        }
        if !self.classes.is_empty() {
            let class_val = attr_get_ci(el.attrs, "class").unwrap_or("");
            let tokens: Vec<&str> = class_val.split_whitespace().collect();
            for c in &self.classes {
                if !tokens.contains(&c.as_str()) {
                    return false;
                }
            }
        }
        for m in &self.attrs {
            let actual = attr_get_ci(el.attrs, &m.name);
            let Some(actual_val) = actual else {
                return false;
            };
            if let (Some(op), Some(expected)) = (m.op, m.value.as_deref()) {
                let ok = match op {
                    AttrOp::Eq => actual_val == expected,
                    AttrOp::Prefix => actual_val.starts_with(expected),
                    AttrOp::Suffix => actual_val.ends_with(expected),
                    AttrOp::Contains => actual_val.contains(expected),
                    AttrOp::Word => actual_val.split_whitespace().any(|w| w == expected),
                };
                if !ok {
                    return false;
                }
            }
        }
        true
    }
}

fn attr_get_ci<'a>(attrs: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    if let Some(v) = attrs.get(name) {
        return Some(v.as_str());
    }
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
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
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            ',' if bracket == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn parse_complex(input: &str) -> Result<ComplexSelector> {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut parts = Vec::new();
    let mut pending = Combinator::None;

    while i < bytes.len() {
        let mut saw_ws = false;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            saw_ws = true;
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'>' {
            pending = Combinator::Child;
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
        } else if saw_ws && !parts.is_empty() {
            pending = Combinator::Descendant;
        }
        let (compound, next_i) = parse_compound(input, i)?;
        if next_i == i {
            return Err(DcastError::InvalidSelector(format!(
                "unexpected character '{}' in selector '{input}'",
                input[i..].chars().next().unwrap_or('?')
            )));
        }
        parts.push((pending, compound));
        pending = Combinator::None;
        i = next_i;
    }

    if parts.is_empty() {
        return Err(DcastError::InvalidSelector(format!(
            "empty selector '{input}'"
        )));
    }
    Ok(ComplexSelector { parts })
}

fn parse_compound(input: &str, mut i: usize) -> Result<(CompoundSelector, usize)> {
    let mut sel = CompoundSelector::default();
    let bytes = input.as_bytes();
    let start = i;

    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() || c == b'>' {
            break;
        }
        match c {
            b'*' => {
                sel.tag = Some("*".into());
                i += 1;
            }
            b'#' => {
                i += 1;
                let (ident, ni) = read_ident(input, i, false);
                if ident.is_empty() {
                    return Err(DcastError::InvalidSelector(format!(
                        "expected id after '#' in '{input}'"
                    )));
                }
                sel.id = Some(ident);
                i = ni;
            }
            b'.' => {
                i += 1;
                let (ident, ni) = read_ident(input, i, false);
                if ident.is_empty() {
                    return Err(DcastError::InvalidSelector(format!(
                        "expected class after '.' in '{input}'"
                    )));
                }
                sel.classes.push(ident);
                i = ni;
            }
            b'[' => {
                let (matcher, ni) = parse_attr(input, i)?;
                sel.attrs.push(matcher);
                i = ni;
            }
            _ if i == start && (c.is_ascii_alphabetic() || c == b'_' || c == b'-') => {
                let (ident, ni) = read_ident(input, i, false);
                sel.tag = Some(ident.to_ascii_lowercase());
                i = ni;
            }
            b':' => {
                return Err(DcastError::InvalidSelector(format!(
                    "pseudo-classes and pseudo-elements are not supported ('{}' in '{input}'); escape a literal colon as '\\:'",
                    &input[i..]
                )));
            }
            _ => {
                return Err(DcastError::InvalidSelector(format!(
                    "unsupported token in selector '{input}' at offset {i}"
                )));
            }
        }
    }

    Ok((sel, i))
}

/// Reads a CSS identifier. A backslash escapes the next character (`.md\:flex` is the class
/// `md:flex`). An unescaped `:` ends a tag, id or class (it would start a pseudo-class, which is
/// not supported) and is part of an attribute name only (`[xlink:href]`).
fn read_ident(input: &str, start: usize, colon: bool) -> (String, usize) {
    let mut out = String::new();
    let mut chars = input[start..].char_indices().peekable();
    let mut end = input.len();
    while let Some(&(off, c)) = chars.peek() {
        if c == '\\' {
            chars.next();
            match chars.next() {
                Some((_, e)) => out.push(e),
                None => {
                    end = start + off + 1;
                    break;
                }
            }
        } else if c.is_alphanumeric() || c == '-' || c == '_' || (colon && c == ':') || !c.is_ascii() {
            out.push(c);
            chars.next();
        } else {
            end = start + off;
            break;
        }
    }
    (out, end)
}

fn parse_attr(input: &str, start: usize) -> Result<(AttrMatcher, usize)> {
    let bytes = input.as_bytes();
    let mut i = start + 1; // skip '['
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let (name, ni) = read_ident(input, i, true);
    if name.is_empty() {
        return Err(DcastError::InvalidSelector(format!(
            "empty attribute name in '{input}'"
        )));
    }
    i = ni;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return Err(DcastError::InvalidSelector(format!(
            "unclosed '[' in '{input}'"
        )));
    }
    if bytes[i] == b']' {
        return Ok((
            AttrMatcher {
                name: name.to_string(),
                op: None,
                value: None,
            },
            i + 1,
        ));
    }

    let op = match bytes[i] {
        b'=' => {
            i += 1;
            AttrOp::Eq
        }
        b'^' if i + 1 < bytes.len() && bytes[i + 1] == b'=' => {
            i += 2;
            AttrOp::Prefix
        }
        b'$' if i + 1 < bytes.len() && bytes[i + 1] == b'=' => {
            i += 2;
            AttrOp::Suffix
        }
        b'*' if i + 1 < bytes.len() && bytes[i + 1] == b'=' => {
            i += 2;
            AttrOp::Contains
        }
        b'~' if i + 1 < bytes.len() && bytes[i + 1] == b'=' => {
            i += 2;
            AttrOp::Word
        }
        _ => {
            return Err(DcastError::InvalidSelector(format!(
                "unsupported attribute operator in '{input}'"
            )));
        }
    };
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let value = if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
        let q = bytes[i];
        i += 1;
        let mut s = String::new();
        while i < bytes.len() && bytes[i] != q {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 1;
            }
            s.push(bytes[i] as char);
            i += 1;
        }
        if i >= bytes.len() {
            return Err(DcastError::InvalidSelector(format!(
                "unterminated quoted attribute value in '{input}'"
            )));
        }
        i += 1; // skip closing quote
        s
    } else {
        let val_start = i;
        while i < bytes.len() && bytes[i] != b']' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        input[val_start..i].to_string()
    };
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b']' {
        return Err(DcastError::InvalidSelector(format!(
            "missing closing ']' in '{input}'"
        )));
    }
    Ok((
        AttrMatcher {
            name: name.to_string(),
            op: Some(op),
            value: Some(value),
        },
        i + 1,
    ))
}
