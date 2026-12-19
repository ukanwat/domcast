//! The recording journal: an append-only file the recorder writes as it goes, so a recorder that
//! is killed (an agent's timeout, `SIGKILL`) loses at most the last moments, never the recording.
//! `domcast repair` turns a journal into a `.dcast`.
//!
//! What it holds is the stream: each engine event and asset as [`Publisher`] makes it (redacted
//! with the `--redact` rules, URLs packed, sanitized). So its bytes are post-redaction from the
//! first byte (the sink invariant, `domcast_cdp::engine::sink`), like what a stream sends. At
//! stop the recorder writes the footer, then the `.dcast` (redacted with the whole recording
//! known), then removes the journal.
//!
//! Layout (little-endian):
//! - magic `DCJRNL\x01\x00` (8 bytes);
//! - records, each `kind: u8`, `len: u32`, `crc32(payload): u32`, `payload`:
//!   - `H` header JSON `{ createdAt, generator }`, first;
//!   - `E` one event, as a file writes it (`[t, code, payload]`; stylesheet texts are
//!     `dcast://a/<hash>` refs to `A` records, §3.1);
//!   - `A` one asset: `key_len: u8`, key (its hash), `mime_len: u16`, mime, raw bytes;
//!   - `F` footer JSON `{ meta, events: [offset…], assets: [offset…] }`: the final metadata
//!     and an index of the records, written at stop;
//! - after `F`, its offset (`u64`) and `DCJF`.
//!
//! A journal without the footer (or with a torn last record) is read up to its last whole record.

use crate::publish::{PublishOpts, Publisher};
use domcast_cdp::engine::Tap;
use domcast_format::{
    DcastArchive, DcastDocument, DcastError, DcastEvent, DcastMeta, EventPayload, FLAG_HAS_TRACE, FLAG_SANITIZED,
    FrameSnapshot, PageEntry, SheetTexts, sheet_text_ref,
};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::Path;

pub const MAGIC: &[u8; 8] = b"DCJRNL\x01\x00";
const TRAILER: &[u8; 4] = b"DCJF";
/// Record header: kind, length, CRC-32.
const REC_HEAD: usize = 9;

/// The path of the journal for output `out`: `<out>.journal`.
pub fn journal_path(out: &Path) -> std::path::PathBuf {
    let mut p = out.as_os_str().to_owned();
    p.push(".journal");
    p.into()
}

/// Writes the journal (see the module docs). Each record reaches the file (one `write`) as it is
/// made, so the OS has it even if the process is killed right after; the events of one state
/// read are written together when the read ends.
pub struct JournalTap {
    publisher: Publisher,
    file: File,
    offset: u64,
    texts: SheetTexts,
    written: HashSet<String>,
    events: Vec<u64>,
    assets: Vec<u64>,
    read: Option<Vec<DcastEvent>>,
    /// The first write error; nothing more is written after it.
    pub error: Option<std::io::Error>,
}

impl JournalTap {
    /// Creates (truncates) the journal at `path`.
    pub fn create(path: &Path, opts: PublishOpts, created_at: &str, generator: &str) -> Result<Self, crate::StreamError> {
        let publisher = Publisher::new(opts)?;
        let mut file = File::create(path)?;
        file.write_all(MAGIC)?;
        let mut tap = Self {
            publisher,
            file,
            offset: MAGIC.len() as u64,
            texts: SheetTexts::default(),
            written: HashSet::new(),
            events: Vec::new(),
            assets: Vec::new(),
            read: None,
            error: None,
        };
        tap.record(b'H', json!({ "createdAt": created_at, "generator": generator }).to_string().as_bytes());
        match tap.error.take() {
            Some(e) => Err(e.into()),
            None => Ok(tap),
        }
    }

    /// Appends records (one write); returns the offset of the first.
    fn records(&mut self, recs: &[(u8, Vec<u8>)]) -> u64 {
        let at = self.offset;
        if self.error.is_some() || recs.is_empty() {
            return at;
        }
        let mut buf = Vec::with_capacity(recs.iter().map(|(_, p)| p.len() + REC_HEAD).sum());
        for (kind, payload) in recs {
            buf.push(*kind);
            buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            buf.extend_from_slice(&crc32(payload).to_le_bytes());
            buf.extend_from_slice(payload);
        }
        match self.file.write_all(&buf) {
            Ok(()) => self.offset += buf.len() as u64,
            Err(e) => self.error = Some(e),
        }
        at
    }

    fn record(&mut self, kind: u8, payload: &[u8]) -> u64 {
        self.records(&[(kind, payload.to_vec())])
    }

    /// Writes published events: their new stylesheet texts as assets first, then the events.
    fn write_events(&mut self, events: Vec<DcastEvent>) {
        let mut recs = Vec::new();
        for mut ev in events {
            let (written, publisher) = (&mut self.written, &mut self.publisher);
            self.texts.visit_event(&mut ev, &mut |v: &mut String| {
                if v.is_empty() || sheet_text_ref(v).is_some() {
                    return;
                }
                let hash = publisher.asset_key(v.as_bytes());
                if written.insert(hash.clone()) {
                    recs.push((b'A', asset_payload(&hash, domcast_format::CSS_MIME, v.as_bytes())));
                }
                *v = DcastArchive::asset_url(&hash);
            });
            let Ok(json) = serde_json::to_vec(&ev) else { continue };
            recs.push((b'E', json));
        }
        let mut at = self.records(&recs);
        if self.error.is_none() {
            for (kind, payload) in &recs {
                if *kind == b'E' { self.events.push(at) } else { self.assets.push(at) }
                at += (REC_HEAD + payload.len()) as u64;
            }
        }
    }

    fn publish(&mut self, out: Vec<DcastEvent>) {
        match &mut self.read {
            Some(batch) => batch.extend(out),
            None if !out.is_empty() => self.write_events(out),
            None => {}
        }
    }
}

fn asset_payload(key: &str, mime: &str, bytes: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(3 + key.len() + mime.len() + bytes.len());
    p.push(key.len() as u8);
    p.extend_from_slice(key.as_bytes());
    p.extend_from_slice(&(mime.len() as u16).to_le_bytes());
    p.extend_from_slice(mime.as_bytes());
    p.extend_from_slice(bytes);
    p
}

impl Tap for JournalTap {
    fn on_event(&mut self, event: &DcastEvent) {
        let out = self.publisher.event(event.clone());
        self.publish(out);
    }

    fn on_read_result(&mut self, _index: u64, done: bool) {
        if !done {
            self.read = Some(Vec::new());
        } else if let Some(batch) = self.read.take() {
            self.write_events(batch);
        }
    }

    fn on_asset(&mut self, key: &str, mime: &str, bytes: &[u8]) {
        let (asset, fixups) = self.publisher.asset(key, mime, bytes);
        if let Some(a) = asset
            && self.written.insert(a.hash.clone())
        {
            let at = self.record(b'A', &asset_payload(&a.hash, &a.mime, &a.bytes));
            if self.error.is_none() {
                self.assets.push(at);
            }
        }
        self.publish(fixups);
    }

    fn on_end(&mut self, meta: &DcastMeta, _final_state: Option<&(u32, FrameSnapshot)>) {
        if let Some(batch) = self.read.take() {
            self.write_events(batch);
        }
        let footer = json!({ "meta": meta, "events": self.events, "assets": self.assets }).to_string();
        let at = self.record(b'F', footer.as_bytes());
        if self.error.is_none() {
            let mut trailer = at.to_le_bytes().to_vec();
            trailer.extend_from_slice(TRAILER);
            if let Err(e) = self.file.write_all(&trailer).and_then(|_| self.file.sync_all()) {
                self.error = Some(e);
            }
        }
    }
}

/// What [`recover`] found.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Recovered {
    /// The journal was finished (it has its footer): nothing was lost.
    pub complete: bool,
    pub events: usize,
    pub assets: usize,
    /// Bytes after the last whole record (a record the writer was killed in), ignored.
    pub torn_bytes: u64,
    /// The recording's end: the last event's time (ms).
    pub end_ms: u64,
}

/// Reads a journal (finished or not) into a `.dcast` archive: the events and assets up to its
/// last whole record, with metadata from the footer or, without one, from the events.
pub fn recover(bytes: &[u8]) -> Result<(DcastArchive, Recovered), DcastError> {
    let invalid = |m: &str| DcastError::Gzip(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("not a domcast journal: {m}")));
    if bytes.len() < MAGIC.len() || &bytes[..MAGIC.len()] != MAGIC {
        return Err(invalid("bad magic"));
    }
    let mut rep = Recovered::default();
    let (mut header, mut footer) = (None, None);
    let mut events = Vec::new();
    let mut assets: HashMap<String, (String, Vec<u8>)> = HashMap::new();
    let mut i = MAGIC.len();
    while i + REC_HEAD <= bytes.len() {
        let kind = bytes[i];
        let len = u32::from_le_bytes(bytes[i + 1..i + 5].try_into().unwrap()) as usize;
        let crc = u32::from_le_bytes(bytes[i + 5..i + 9].try_into().unwrap());
        let Some(payload) = bytes.get(i + REC_HEAD..i + REC_HEAD + len) else { break };
        if crc32(payload) != crc {
            break;
        }
        match kind {
            b'H' => header = serde_json::from_slice::<serde_json::Value>(payload).ok(),
            b'E' => events.push(domcast_format::parse_json::<DcastEvent>(payload)?),
            b'A' => {
                let Some((key, mime, data)) = parse_asset(payload) else { break };
                assets.insert(key, (mime, data));
            }
            b'F' => {
                footer = serde_json::from_slice::<serde_json::Value>(payload).ok();
                i += REC_HEAD + len;
                rep.complete = bytes.len() == i + 12 && &bytes[i + 8..] == TRAILER;
                break;
            }
            _ => break,
        }
        i += REC_HEAD + len;
    }
    rep.torn_bytes = if rep.complete { 0 } else { (bytes.len() - i) as u64 };
    // Media events were journaled as captured, state events as reads finished: merge them.
    domcast_format::sort_events(&mut events);
    if !matches!(events.first().map(|e| &e.payload), Some(EventPayload::Kf(_))) {
        return Err(DcastError::NoKeyframe { t_ms: 0 });
    }
    // Stylesheet texts back inline (the in-memory form, SCHEMA.md §3.1).
    let mut texts = SheetTexts::default();
    for ev in &mut events {
        texts.visit_event(ev, &mut |v: &mut String| {
            if let Some((_, b)) = sheet_text_ref(v).and_then(|h| assets.get(h)) {
                *v = String::from_utf8_lossy(b).into_owned();
            }
        });
    }
    rep.events = events.len();
    rep.end_ms = events.last().map_or(0, |e| e.t);
    let meta = match footer.as_ref().and_then(|f| serde_json::from_value::<DcastMeta>(f["meta"].clone()).ok()) {
        Some(m) => m,
        None => meta_from_events(&events, header.as_ref(), rep.end_ms),
    };
    let doc = DcastDocument {
        v: 1,
        meta,
        assets: Default::default(),
        audio: Vec::new(),
        events,
        annotations: Vec::new(),
        extra: Default::default(),
    };
    let mut archive = DcastArchive::new(doc);
    for (_, (mime, data)) in assets {
        if mime != domcast_format::CSS_MIME {
            archive.add_asset(data, mime, None);
        }
    }
    // A reference whose bytes never arrived before the kill points outside the file: removed,
    // as at stop (`PendingArchive::finalize`).
    domcast_cdp::assets::rewrite_archive_assets(&mut archive, &HashMap::new(), &HashMap::new());
    archive.sanitize();
    if archive.doc.has_trace() {
        archive.flags |= FLAG_HAS_TRACE;
    }
    archive.flags |= FLAG_SANITIZED;
    rep.assets = archive.assets.len();
    Ok((archive, rep))
}

fn parse_asset(p: &[u8]) -> Option<(String, String, Vec<u8>)> {
    let kl = *p.first()? as usize;
    let key = std::str::from_utf8(p.get(1..1 + kl)?).ok()?.to_string();
    let ml = u16::from_le_bytes(p.get(1 + kl..3 + kl)?.try_into().ok()?) as usize;
    let mime = std::str::from_utf8(p.get(3 + kl..3 + kl + ml)?).ok()?.to_string();
    Some((key, mime, p.get(3 + kl + ml..)?.to_vec()))
}

/// The metadata of an unfinished journal, from its events (as `on_end` would have said it).
fn meta_from_events(events: &[DcastEvent], header: Option<&serde_json::Value>, end_ms: u64) -> DcastMeta {
    let s = |k: &str| header.and_then(|h| h[k].as_str()).unwrap_or("").to_string();
    let first = match &events[0].payload {
        EventPayload::Kf(kf) => &kf.frame,
        _ => unreachable!("checked: the first event is a keyframe"),
    };
    let mut pages = Vec::new();
    for e in events {
        if let EventPayload::Kf(kf) = &e.payload
            && pages.last().is_none_or(|p: &PageEntry| p.epoch != kf.epoch)
        {
            pages.push(PageEntry { t: e.t, url: kf.frame.url.clone(), title: kf.frame.title.clone(), epoch: kf.epoch, extra: Default::default() });
        }
    }
    DcastMeta {
        created_at: s("createdAt"),
        generator: s("generator"),
        title: first.title.clone(),
        url: first.url.clone(),
        viewport: first.vp.clone(),
        color_scheme: first.color_scheme.unwrap_or_default(),
        duration_ms: end_ms,
        pages,
        markers: Vec::new(),
        extra: Default::default(),
    }
}

/// CRC-32 (IEEE), as gzip uses.
fn crc32(b: &[u8]) -> u32 {
    let mut c = flate2::Crc::new();
    c.update(b);
    c.sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::publish::tests::{el, frame, kf};
    use domcast_format::{DomNode, MutEvent};

    fn write(path: &Path, opts: PublishOpts, end: bool) {
        let mut j = JournalTap::create(path, opts, "2026-12-23T00:00:00Z", "domcast/test").unwrap();
        let tree = el(1, "html", &[], vec![el(2, "body", &[], vec![
            el(3, "p", &[("class", "secret")], vec![DomNode::text(4, "card 4242")]),
            el(5, "img", &[("src", "/a.png")], vec![]),
            el(6, "img", &[("src", "/never-loaded.png")], vec![]),
        ])]);
        let mut f = frame(tree, vec![], vec![]);
        f.sheets.push(domcast_format::StyleSheetRecord { id: 1, css: "p{color:red}".into(), media: None, disabled: None, adopted: None, extra: Default::default() });
        j.on_event(&kf(0, f));
        j.on_asset("http://site.test/a.png", "image/png", b"\x89PNG fake");
        for i in 1..=5u64 {
            let m = MutEvent { epoch: 1, txt: vec![(4, format!("card 4242 #{i}"))], ..Default::default() };
            j.on_read_result(i, false);
            j.on_event(&DcastEvent::new(i * 100, EventPayload::Mut(m)));
            j.on_read_result(i, true);
        }
        if end {
            let meta = recover(&std::fs::read(path).unwrap()).unwrap().0.doc.meta;
            j.on_end(&meta, None);
        }
        assert!(j.error.is_none());
    }

    fn redact() -> PublishOpts {
        let spec = serde_json::from_str(r#"{"ops":[{"op":"redact","selector":".secret"}]}"#).unwrap();
        PublishOpts { redact: Some(spec) }
    }

    #[test]
    fn a_finished_journal_recovers_whole_and_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("j.dcast.journal");
        write(&p, redact(), true);
        let bytes = std::fs::read(&p).unwrap();
        assert!(!bytes.windows(4).any(|w| w == b"4242"), "the journal's bytes are redacted");
        let (a, rep) = recover(&bytes).unwrap();
        assert!(rep.complete && rep.torn_bytes == 0, "{rep:?}");
        // The keyframe, the image's fix-up once its bytes came, five text changes.
        assert_eq!((rep.events, rep.end_ms), (7, 500));
        let back = DcastArchive::decode(&a.encode().unwrap()).unwrap();
        let report = domcast_format::verify_archive(&back);
        assert!(report.ok, "{:?}", report.violations);
        let json = serde_json::to_string(&back.doc).unwrap();
        assert!(json.contains("p{color:red}") && !json.contains("never-loaded"), "{json}");
        assert_eq!(back.assets.len(), 1, "the image (stylesheet text is inline in memory)");
    }

    #[test]
    fn a_journal_cut_anywhere_recovers_up_to_its_last_whole_record() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("j.dcast.journal");
        write(&p, PublishOpts::default(), false);
        let bytes = std::fs::read(&p).unwrap();
        let whole = recover(&bytes).unwrap().1;
        assert!(!whole.complete && whole.events == 7, "{whole:?}");
        let mut prev = whole.events;
        for cut in (MAGIC.len()..bytes.len()).rev().step_by(7) {
            match recover(&bytes[..cut]) {
                Ok((a, rep)) => {
                    assert!(rep.events <= prev, "a shorter journal never holds more");
                    let back = DcastArchive::decode(&a.encode().unwrap()).unwrap();
                    assert!(domcast_format::verify_archive(&back).ok, "cut at {cut}");
                    prev = rep.events;
                }
                // Cut before the first keyframe was whole: nothing to recover.
                Err(e) => assert!(matches!(e, DcastError::NoKeyframe { .. }), "cut at {cut}: {e}"),
            }
        }
    }
}
