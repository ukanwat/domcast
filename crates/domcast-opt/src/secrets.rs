//! The starts of a secret: what a field held on the way to a value a text rule matched.
//!
//! A rule can't match `jane.do`, but once the field that held it went on to
//! `jane.doe@example.com`, it is known to be the start of a secret, and a page may have copied it
//! anywhere (a "no results for jane.do" line, a request URL, the title). [`Secrets`] finds those
//! copies. It is exact about what counts:
//! - any start of a match that was built up key by key, where it stands as a word of its own (a
//!   field need not have held just that start: several keys may share one read of the page, while
//!   the console saw each);
//! - any state of a typed value, from empty to the match: strings that equal it.
//!
//! Both only from [`MIN_CHARS`] characters: shorter ones (`j`, `Jan`) are everywhere in ordinary
//! text. (Those go when they are in the field itself or a mirror of it, see `patch.rs`.)

use crate::normalize::views;
use std::collections::{BTreeSet, HashSet};
use std::ops::Range;

pub(crate) const MIN_CHARS: usize = 4;
/// Longest match whose starts are followed.
const MAX_MATCH: usize = 1024;

#[derive(Default)]
pub(crate) struct Secrets {
    /// Matches that were built up key by key.
    typed: BTreeSet<String>,
    /// States of typed values on the way to a match, of any length.
    states: HashSet<String>,
    /// Everything a secret text said, of any length. (Not attributes: an earlier `href` can be
    /// the page's own URL.)
    said: HashSet<String>,
}

impl Secrets {
    pub(crate) fn is_empty(&self) -> bool {
        self.typed.is_empty() && self.states.is_empty() && self.said.is_empty()
    }

    /// `m` was typed: its starts are secrets.
    pub(crate) fn add_typed(&mut self, m: &str) {
        self.typed.insert(m.to_string());
    }

    /// A text held `state` before or after a value with the match `m`: typed, if `state` is a
    /// start of it or ends with one that is no coincidence.
    pub(crate) fn add_text(&mut self, state: &str, m: &str) {
        let longest = state.len().min(m.len().saturating_sub(1)).min(MAX_MATCH);
        let len = (1..=longest).rev().find(|&n| m.is_char_boundary(n) && state.ends_with(&m[..n]));
        if len.is_some_and(|n| n == state.len() || m[..n].chars().count() >= MIN_CHARS) {
            self.add_typed(m);
        }
    }

    pub(crate) fn add_state(&mut self, state: &str) {
        self.states.insert(state.to_string());
    }

    pub(crate) fn add_said(&mut self, s: &str) {
        self.said.insert(s.trim().to_string());
    }

    /// `s` repeats what a secret field said (the page's title says its `<title>`, a click's label
    /// the text of what was clicked), or is a state of a typed secret.
    pub(crate) fn repeats(&self, s: &str) -> bool {
        self.said.contains(s.trim()) || self.states.contains(s)
    }

    /// `s` is a state of a typed secret (of any length).
    pub(crate) fn is_state(&self, s: &str) -> bool {
        self.states.contains(s)
    }

    /// Whether any normalised view of `s` holds a start of a secret.
    pub(crate) fn within(&self, s: &str) -> bool {
        !(self.typed.is_empty() && self.states.is_empty()) && views(s).iter().any(|v| !self.find(v).is_empty())
    }

    /// Where `s` holds starts of secrets, in order, not overlapping.
    fn find(&self, s: &str) -> Vec<Range<usize>> {
        if self.states.contains(s) && s.chars().count() >= MIN_CHARS {
            return std::iter::once(0..s.len()).collect();
        }
        let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
        let mut out: Vec<Range<usize>> = Vec::new();
        for m in &self.typed {
            // (A URL's scheme is no secret, and it starts every other URL too.)
            let least = m.find("://").map_or(0, |i| m[..i].chars().count() + 3).max(MIN_CHARS - 1) + 1;
            let Some((head, _)) = m.char_indices().nth(least - 1) else { continue };
            let head = &m[..head + m[head..].chars().next().map_or(0, char::len_utf8)];
            for (at, _) in s.match_indices(head) {
                if word(s[..at].chars().next_back()) && word(m.chars().next()) {
                    continue;
                }
                // The longest start that ends where a word ends.
                let same = m.chars().zip(s[at..].chars()).take_while(|(a, b)| a == b).map(|(c, _)| c.len_utf8()).sum::<usize>();
                let end = m[..same].char_indices().rev().map(|(i, c)| i + c.len_utf8()).take_while(|&n| n >= head.len());
                let mut end = end.filter(|&n| !(word(m[..n].chars().next_back()) && word(s[at + n..].chars().next())));
                out.extend(end.next().map(|n| at..at + n));
            }
        }
        out.sort_by_key(|r| (r.start, usize::MAX - r.end));
        let mut from = 0;
        out.retain(|r| {
            let keep = r.start >= from;
            if keep {
                from = r.end;
            }
            keep
        });
        out
    }

    /// Replaces the starts of secrets in `s`.
    pub(crate) fn replace_in(&self, s: &str, with: &str) -> (String, usize) {
        let found = self.find(s);
        let mut out = s.to_string();
        for r in found.iter().rev() {
            out.replace_range(r.clone(), with);
        }
        (out, found.len())
    }
}

/// What kind of text a string is, for the starts of secrets: words of code are not text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Said {
    Text,
    /// A stylesheet: only what its quoted strings say (`content: "…"`).
    Css,
    /// XML/HTML: only what stands between tags.
    Markup,
}

/// Runs `f` on the parts of `s` that are text.
pub(crate) fn each_text(s: &mut String, said: Said, f: &mut dyn FnMut(&mut String)) {
    let parts: Vec<Range<usize>> = match said {
        Said::Text => return f(s),
        Said::Css => quoted(s),
        Said::Markup => {
            let mut parts = Vec::new();
            let mut from = 0;
            while let Some(open) = s[from..].find('<').map(|i| from + i) {
                parts.push(from..open);
                from = s[open..].find('>').map_or(s.len(), |i| open + i + 1);
            }
            parts.push(from..s.len());
            parts
        }
    };
    for r in parts.into_iter().rev() {
        let mut part = s[r.clone()].to_string();
        f(&mut part);
        if part != s[r.clone()] {
            s.replace_range(r, &part);
        }
    }
}

/// The insides of the quoted strings of a stylesheet.
fn quoted(s: &str) -> Vec<Range<usize>> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let q = b[i];
        i += 1;
        if q != b'"' && q != b'\'' {
            continue;
        }
        let from = i;
        while i < b.len() && b[i] != q {
            i += if b[i] == b'\\' { 2 } else { 1 };
        }
        let end = i.min(b.len());
        // (An escape can end inside a character; quotes themselves are ASCII.)
        if s.is_char_boundary(end) {
            out.push(from..end);
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_are_whole_words_and_the_longest_wins() {
        let mut s = Secrets::default();
        s.add_text("Contact", "jane.doe@example.com");
        s.add_text("Hi j", "jane.doe@example.com");
        assert!(s.is_empty(), "a coincidence of one letter");
        s.add_text("j", "jane.doe@example.com");
        assert_eq!(s.replace_in("jane.do, janeway, xjane, jane!", "*").0, "*, janeway, xjane, *!");
        assert_eq!(s.replace_in("jan", "*").1, 0);
        assert!(s.within("/s?q=jane.doe%40e&x"));
        s.add_typed("https://intra.test/a");
        assert_eq!(s.replace_in("https://b.test https://intra", "*").0, "https://b.test *");
        s.add_state("Dear Jane");
        assert_eq!(s.replace_in("Dear Jane", "*").0, "*");
        assert_eq!(s.replace_in("Dear Janet", "*").1, 0);
    }

    #[test]
    fn code_is_not_text() {
        let up = |s: &str, said| {
            let mut s = s.to_string();
            each_text(&mut s, said, &mut |p| *p = p.to_uppercase());
            s
        };
        assert_eq!(up(r#"a{content:"x\"y"} b{c:'z'}"#, Said::Css), r#"a{content:"X\"Y"} b{c:'Z'}"#);
        assert_eq!(up("a{content:\"é\\", Said::Css), "a{content:\"é\\".replace('é', "É"));
        assert_eq!(up("<svg a='b'><t>hi</t>x", Said::Markup), "<svg a='b'><t>HI</t>X");
    }
}
