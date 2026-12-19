//! The one rule for URLs in a recording: an attribute that makes a browser load something
//! (a subresource) must reference a packed asset (`dcast://a/<hash>`) or be self-contained;
//! anything else is removed. Recorders rewrite by it and verifiers check it, with the same
//! definitions. Navigation URLs (`<a href>`, `<form action>`) load nothing and are not
//! subresources.

use crate::{DomNode, Namespace};
use std::collections::HashMap;

/// How an attribute holds subresource URLs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlAttr {
    /// Not a subresource URL.
    None,
    /// One URL.
    Single,
    /// A `srcset`-style candidate list.
    Srcset,
}

/// Whether `attr` of element `tag` (both lowercase) is a URL the browser loads.
pub fn subresource_attr(tag: &str, attr: &str, ns: Option<Namespace>) -> UrlAttr {
    match (attr, tag) {
        ("srcset" | "imagesrcset", _) => UrlAttr::Srcset,
        ("background", _) => UrlAttr::Single,
        ("poster", "video") => UrlAttr::Single,
        ("src", "img" | "source" | "video" | "audio" | "track" | "embed" | "iframe" | "frame" | "input" | "script") => {
            UrlAttr::Single
        }
        ("data", "object") => UrlAttr::Single,
        // Every `<link>` loads (or may load) its href: icon, manifest, preload, prefetch, ...
        ("href", "link") => UrlAttr::Single,
        ("href" | "xlink:href", t) if ns == Some(Namespace::Svg) && t != "a" => UrlAttr::Single,
        _ => UrlAttr::None,
    }
}

/// A URL that needs nothing from outside the recording: empty, same-document `#fragment`,
/// `data:`, a packed `dcast:` asset, or `about:blank`.
pub fn is_self_contained_url(url: &str) -> bool {
    let u = url.trim();
    let lower = u.get(..6).unwrap_or(u).to_ascii_lowercase();
    u.is_empty()
        || u.starts_with('#')
        || lower.starts_with("data:")
        || lower.starts_with("dcast:")
        || u.eq_ignore_ascii_case("about:blank")
}

/// Element ids -> (lowercase tag, namespace), so attribute mutations (which carry only an id)
/// get the same rule as attributes in trees. Feed every keyframe tree and added node in order.
#[derive(Debug, Default, Clone)]
pub struct ElementIndex(HashMap<u32, (String, Option<Namespace>)>);

impl ElementIndex {
    pub fn add_tree(&mut self, root: &DomNode) {
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            match n {
                DomNode::Element { id, tag, ns, children, .. } => {
                    self.0.insert(*id, (tag.to_ascii_lowercase(), *ns));
                    stack.extend(children);
                }
                DomNode::ShadowRoot { children, .. } => stack.extend(children),
                DomNode::Frame { frame, .. } => stack.push(&frame.tree),
                _ => {}
            }
        }
    }

    /// How attribute `attr` of element `id` holds subresource URLs.
    pub fn subresource_attr(&self, id: u32, attr: &str) -> UrlAttr {
        match self.0.get(&id) {
            Some((tag, ns)) => subresource_attr(tag, &attr.to_ascii_lowercase(), *ns),
            None => UrlAttr::None,
        }
    }
}

/// One `srcset` candidate: URL and its descriptor (`2x`, `640w`, or empty).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrcsetCandidate {
    pub url: String,
    pub descriptor: String,
}

/// Parses a `srcset` attribute (WHATWG "parse a srcset attribute": URLs end at whitespace, so
/// commas inside `data:` URLs are kept; a URL's trailing commas end the candidate).
pub fn parse_srcset(input: &str) -> Vec<SrcsetCandidate> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == ',') {
            i += 1;
        }
        if i >= chars.len() {
            return out;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        let mut url: String = chars[start..i].iter().collect();
        let mut descriptor = String::new();
        if url.ends_with(',') {
            url = url.trim_end_matches(',').to_string();
        } else {
            // Descriptors run to the next comma outside parentheses.
            let mut depth = 0usize;
            while i < chars.len() {
                match chars[i] {
                    '(' => depth += 1,
                    ')' => depth = depth.saturating_sub(1),
                    ',' if depth == 0 => {
                        i += 1;
                        break;
                    }
                    _ => {}
                }
                descriptor.push(chars[i]);
                i += 1;
            }
        }
        if !url.is_empty() {
            out.push(SrcsetCandidate {
                url,
                descriptor: descriptor.split_whitespace().collect::<Vec<_>>().join(" "),
            });
        }
    }
}

/// Serializes candidates back into a `srcset` value.
pub fn format_srcset(candidates: &[SrcsetCandidate]) -> String {
    candidates
        .iter()
        .map(|c| if c.descriptor.is_empty() { c.url.clone() } else { format!("{} {}", c.url, c.descriptor) })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srcset_keeps_commas_inside_data_urls() {
        let c = parse_srcset("data:image/png;base64,AAA= 1x, /b.png 2x,/c.png 640w, d.png");
        let urls: Vec<&str> = c.iter().map(|c| c.url.as_str()).collect();
        assert_eq!(urls, ["data:image/png;base64,AAA=", "/b.png", "/c.png", "d.png"]);
        assert_eq!(c[1].descriptor, "2x");
        assert_eq!(c[3].descriptor, "");
        assert_eq!(format_srcset(&c[1..3]), "/b.png 2x, /c.png 640w");
    }

    #[test]
    fn every_link_href_is_a_subresource_but_anchors_are_not() {
        assert_eq!(subresource_attr("link", "href", None), UrlAttr::Single);
        assert_eq!(subresource_attr("a", "href", None), UrlAttr::None);
        assert_eq!(subresource_attr("a", "href", Some(Namespace::Svg)), UrlAttr::None);
        assert_eq!(subresource_attr("use", "href", Some(Namespace::Svg)), UrlAttr::Single);
        assert_eq!(subresource_attr("link", "imagesrcset", None), UrlAttr::Srcset);
        assert!(is_self_contained_url("#icon") && is_self_contained_url("dcast://a/ab") && !is_self_contained_url("/favicon.ico"));
    }
}
