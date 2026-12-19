//! Every string a recording carries, through one visitor.
//!
//! A recording's content is its JSON (every string value of the document: DOM text and
//! attributes, form values, URLs, titles, stylesheets, locators, marks, annotations, traces,
//! asset provenance, ...) plus the bytes of its text assets (stylesheets, SVG, JSON, XML,
//! scripts, ...). Text redaction and PII verification both go through [`each_string`] /
//! [`rewrite_strings`] and [`text_assets`], so neither has a list of fields to keep up to date
//! as the schema grows. Object keys (attribute names, asset keys) are structure, not content.
//! Pixels (images, canvas bitmaps, tiles, media) are not text and can't be text-redacted; a
//! selector rule removes them.

use crate::secrets::Said;
use domcast_format::{Annotation, DcastArchive, DcastDocument, DcastError, DcastEvent, EventPayload, PtrEvent, Result, parse_json};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

/// Calls `f(path, node id, string)` for every string value inside `v`; the node id is that of
/// the innermost node around the string: an object's `id`, or the `id` of a `[id, "name", ...]`
/// tuple (a DOM node, a `mut` change).
fn each_string(v: &Value, path: &mut String, id: Option<u32>, f: &mut dyn FnMut(&str, Option<u32>, &str)) {
    match v {
        Value::String(s) => f(path, id, s),
        Value::Array(a) => {
            let id = match (a.first().and_then(Value::as_u64), a.get(1)) {
                (Some(n), Some(Value::String(_))) => Some(n as u32),
                _ => id,
            };
            for (i, x) in a.iter().enumerate() {
                let len = path.len();
                path.push_str(&format!("[{i}]"));
                each_string(x, path, id, f);
                path.truncate(len);
            }
        }
        Value::Object(o) => {
            let id = o.get("id").and_then(Value::as_u64).map(|n| n as u32).or(id);
            for (k, x) in o {
                let len = path.len();
                path.push('.');
                path.push_str(k);
                each_string(x, path, id, f);
                path.truncate(len);
            }
        }
        _ => {}
    }
}

/// `x` as a JSON value, through JSON text the way the codec reads it ([`parse_json`]: the same
/// depth bound and stack), so it costs no new serde code (the `@domcast/core` WASM build) and
/// deep DOMs behave as in decoding.
fn value_of<T: Serialize>(x: &T) -> Result<Value> {
    parse(&serde_json::to_vec(x)?)
}

fn parse<T: DeserializeOwned>(json: &[u8]) -> Result<T> {
    parse_json(json)
}

/// Runs `f` on every string value inside `v`; true if any changed.
fn each_string_mut(v: &mut Value, f: &mut dyn FnMut(&mut String)) -> bool {
    match v {
        Value::String(s) => {
            let old = s.clone();
            f(s);
            old != *s
        }
        Value::Array(a) => a.iter_mut().fold(false, |c, x| each_string_mut(x, f) | c),
        Value::Object(o) => o.values_mut().fold(false, |c, x| each_string_mut(x, f) | c),
        _ => false,
    }
}

/// Runs `f` over every string of `x` (as serialized) and writes the result back if any string
/// changed. Fails if the result is no longer valid: the rule also matched part of the format's
/// own structure (an enum value such as a pointer kind).
pub(crate) fn rewrite_strings<T: Serialize + DeserializeOwned>(x: &mut T, f: &mut dyn FnMut(&mut String)) -> Result<()> {
    let mut v = value_of(&*x)?;
    if each_string_mut(&mut v, f) {
        *x = parse(&serde_json::to_vec(&v)?).map_err(structure_error)?;
    }
    Ok(())
}

fn structure_error(e: DcastError) -> DcastError {
    DcastError::InvalidSelector(format!(
        "the text rule also matches the recording's own structure ({e}); make the pattern more specific"
    ))
}

/// [`rewrite_strings`] for one event: its payload (`[t, code, payload]`; the code is structure).
pub(crate) fn rewrite_event_strings(ev: &mut DcastEvent, f: &mut dyn FnMut(&mut String)) -> Result<()> {
    let mut v = value_of(&*ev)?;
    if v.as_array_mut().and_then(|a| a.get_mut(2)).is_some_and(|p| each_string_mut(p, f)) {
        *ev = parse(&serde_json::to_vec(&v)?).map_err(structure_error)?;
    }
    Ok(())
}

/// [`rewrite_strings`] for a whole document.
pub(crate) fn rewrite_document_strings(doc: &mut DcastDocument, f: &mut dyn FnMut(&mut String)) -> Result<()> {
    for ev in &mut doc.events {
        rewrite_event_strings(ev, f)?;
    }
    let events = std::mem::take(&mut doc.events);
    let r = rewrite_strings(doc, f);
    doc.events = events;
    r
}

/// Runs `f` on every string of `ev` outside the DOM that says something: labels, titles, URLs,
/// console and network text, marks, stylesheets. Unlike [`rewrite_event_strings`] it leaves out
/// what is structure (enum values, CSS property names, roles), so it can take rules that match
/// single words.
pub(crate) fn each_said(ev: &mut DcastEvent, f: &mut dyn FnMut(&mut String, Said)) {
    let mut text = |s: &mut String| f(s, Said::Text);
    match &mut ev.payload {
        EventPayload::Kf(kf) => {
            text(&mut kf.frame.url);
            text(&mut kf.frame.title);
            kf.frame.sheets.iter_mut().for_each(|s| f(&mut s.css, Said::Css));
        }
        EventPayload::Css(c) => [&mut c.css, &mut c.rule].into_iter().flatten().for_each(|s| f(s, Said::Css)),
        EventPayload::Ptr(p) => each_pointer_string(p, &mut text),
        EventPayload::Nav(n) => [&mut n.url, &mut n.title].into_iter().for_each(text),
        EventPayload::Log(l) => text(&mut l.text),
        EventPayload::Net(n) => {
            text(&mut n.url);
            [&mut n.req_body, &mut n.res_body].into_iter().flatten().for_each(text);
        }
        EventPayload::Mark(m) => {
            text(&mut m.name);
            [&mut m.label, &mut m.sel].into_iter().flatten().for_each(&mut text);
            if let Some(v) = &mut m.data {
                each_string_mut(v, &mut text);
            }
        }
        EventPayload::Unknown(u) => {
            each_string_mut(&mut u.raw, &mut text);
        }
        _ => {}
    }
}

/// [`each_said`] for an annotation.
pub(crate) fn each_said_note(a: &mut Annotation, f: &mut dyn FnMut(&mut String, Said)) {
    f(&mut a.text, Said::Text);
    if let Some(v) = &mut a.meta {
        each_string_mut(v, &mut |s| f(s, Said::Text));
    }
}

/// [`each_said`] for a whole archive.
pub(crate) fn each_said_everywhere(archive: &mut DcastArchive, f: &mut dyn FnMut(&mut String, Said)) -> Result<()> {
    let doc = &mut archive.doc;
    doc.events.iter_mut().for_each(|ev| each_said(ev, f));
    doc.annotations.iter_mut().for_each(|a| each_said_note(a, f));
    let meta = &mut doc.meta;
    let mut text = |s: &mut String| f(s, Said::Text);
    text(&mut meta.title);
    text(&mut meta.url);
    for p in &mut meta.pages {
        text(&mut p.title);
        text(&mut p.url);
    }
    for m in &mut meta.markers {
        text(&mut m.name);
        m.label.iter_mut().for_each(&mut text);
        if let Some(v) = &mut m.data {
            each_string_mut(v, &mut text);
        }
    }
    doc.assets.values_mut().filter_map(|a| a.orig_url.as_mut()).for_each(text);
    rewrite_text_assets_as(archive, &mut |mime, s| {
        let m = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        f(s, match m.as_str() {
            "text/css" => Said::Css,
            "text/html" => Said::Markup,
            _ if m.ends_with("xml") => Said::Markup,
            _ => Said::Text,
        })
    })
}

/// Every string a pointer event says about its target: label, selector and locator (all but the
/// role, which is structure and which a redacted element keeps).
pub(crate) fn each_pointer_string(ptr: &mut PtrEvent, f: &mut dyn FnMut(&mut String)) {
    for s in [ptr.label.as_mut(), ptr.sel.as_mut()].into_iter().flatten() {
        f(s);
    }
    if let Some(loc) = ptr.loc.as_mut() {
        let role = std::mem::take(&mut loc.role);
        let _ = rewrite_strings(loc, f);
        loc.role = role;
    }
}

/// Calls `f` on every string of an event's payload.
pub(crate) fn each_event_string(ev: &DcastEvent, f: &mut dyn FnMut(&str)) {
    if let Ok(v) = value_of(ev)
        && let Some(p) = v.get(2)
    {
        each_string(p, &mut String::new(), None, &mut |_, _, s| f(s));
    }
}

/// Called with (time, node id, location, string).
pub(crate) type StringVisitor<'a> = dyn FnMut(u64, Option<u32>, &str, &str) + 'a;

/// Calls `f(t, node id, location, string)` for every string of the document (event codes
/// excepted) and for the text of every text asset (`asset <key> <mime>`): the whole content of
/// a recording.
pub(crate) fn each_archive_string(archive: &DcastArchive, f: &mut StringVisitor) {
    for (i, ev) in archive.doc.events.iter().enumerate() {
        if let Ok(Value::Array(a)) = value_of(ev)
            && let Some(p) = a.get(2)
        {
            let mut path = format!("events[{i}].{}", ev.code());
            each_string(p, &mut path, None, &mut |loc, id, s| f(ev.t, id, loc, s));
        }
    }
    let rest = DcastDocument { events: Vec::new(), ..archive.doc.clone() };
    if let Ok(v) = value_of(&rest) {
        each_string(&v, &mut String::new(), None, &mut |loc, id, s| f(0, id, loc.trim_start_matches('.'), s));
    }
    for (k, mime, text) in text_assets(archive) {
        f(0, None, &format!("asset {k} {mime}"), &text);
    }
}

/// MIME types whose bytes are text a page shows or loads (stylesheets, SVG, JSON, XML, scripts).
pub fn is_text_mime(mime: &str) -> bool {
    let m = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    m.starts_with("text/")
        || m.ends_with("+xml")
        || m.ends_with("+json")
        || matches!(
            m.as_str(),
            "application/json" | "application/xml" | "application/javascript" | "application/ecmascript" | "application/x-javascript"
        )
}

/// Bytes as text: UTF-8, or else Latin-1 (every byte one char), so any byte string can be scanned
/// and rewritten without loss.
pub(crate) fn bytes_to_text(bytes: &[u8]) -> (String, bool) {
    match std::str::from_utf8(bytes) {
        Ok(s) => (s.to_string(), true),
        Err(_) => (bytes.iter().map(|&b| b as char).collect(), false),
    }
}

pub(crate) fn text_to_bytes(text: &str, utf8: bool) -> Vec<u8> {
    if utf8 || text.chars().any(|c| c as u32 > 0xff) {
        text.as_bytes().to_vec()
    } else {
        text.chars().map(|c| c as u8).collect()
    }
}

/// `(key, mime, text)` of every text asset of the archive, in key order.
pub(crate) fn text_assets(archive: &DcastArchive) -> Vec<(String, String, String)> {
    archive
        .doc
        .assets
        .iter()
        .filter(|(_, e)| is_text_mime(&e.mime))
        .filter_map(|(k, e)| Some((k.clone(), e.mime.clone(), bytes_to_text(archive.assets.get(k)?).0)))
        .collect()
}

/// Rewrites the bytes of every text asset with `f`. An asset whose bytes change gets the key of
/// its new bytes, and every reference to the old key (`dcast://a/<key>` in any string, or the
/// bare key) follows it.
pub(crate) fn rewrite_text_assets(archive: &mut DcastArchive, f: &mut dyn FnMut(&mut String)) -> Result<()> {
    rewrite_text_assets_as(archive, &mut |_, s| f(s))
}

/// [`rewrite_text_assets`], with each asset's MIME type.
fn rewrite_text_assets_as(archive: &mut DcastArchive, f: &mut dyn FnMut(&str, &mut String)) -> Result<()> {
    let keys: Vec<(String, String)> =
        archive.doc.assets.iter().filter(|(_, e)| is_text_mime(&e.mime)).map(|(k, e)| (k.clone(), e.mime.clone())).collect();
    let mut renamed = Vec::new();
    for (key, mime) in keys {
        let Some(bytes) = archive.assets.get(&key) else { continue };
        let (mut text, utf8) = bytes_to_text(bytes);
        let before = text.clone();
        f(&mime, &mut text);
        if text == before {
            continue;
        }
        let entry = archive.doc.assets.remove(&key).expect("listed above");
        archive.assets.remove(&key);
        let new_key = archive.add_asset(text_to_bytes(&text, utf8), mime, entry.orig_url);
        renamed.push((key, new_key));
    }
    if !renamed.is_empty() {
        rewrite_document_strings(&mut archive.doc, &mut |s| {
            for (old, new) in &renamed {
                if s.contains(old.as_str()) {
                    *s = s.replace(old.as_str(), new);
                }
            }
        })?;
    }
    Ok(())
}
