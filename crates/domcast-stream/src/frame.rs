//! Wire framing: every WebSocket binary message is `[u8 type][u32 seq LE][payload]`.
//!
//! JSON payloads are sent as-is when small and gzipped when larger (`GZIP_MIN`); a reader tells
//! them apart by the gzip magic `1f 8b`, which JSON text can never start with. `ASSET` payloads
//! are `[u32 LE header length][header JSON][raw bytes]`, one frame per chunk.

use domcast_format::{DcastEvent, EventPayload};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::sync::LazyLock;
use thiserror::Error;

// Server -> client.
pub const HELLO: u8 = 0x01;
pub const KF: u8 = 0x02;
pub const EVENTS: u8 = 0x03;
pub const ASSET: u8 = 0x04;
// Both directions: the receiver of a PING answers with a PONG echoing it.
pub const PING: u8 = 0x05;
pub const PONG: u8 = 0x06;
pub const END: u8 = 0x07;
/// S->C: a piece of a large frame, `[u32 off LE][u32 total LE][bytes]` of that frame's full
/// encoding; the viewer reassembles it by seq and handles the whole frame.
pub const FRAME_PART: u8 = 0x09;
/// S->C, in order with the state frames: `{hash, sub, lacks}`: from the next frame on the page may
/// draw the characters `lacks`, which the viewer's subset of font `hash` does not have; version
/// `sub`, on its way, does.
pub const FONT: u8 = 0x0A;
/// S->C `[event]` (JSON, never gzipped): one real-time media event (a `tile` frame or an `aud`
/// run), its asset right behind it. Not part of the state's sequence (its seq is the state
/// frame published last, for information): it overtakes state frames, so a page's keyframe on
/// its way never holds sound or pictures.
pub const MEDIA: u8 = 0x0B;
// Client -> server.
pub const RESUME: u8 = 0x10;
pub const HAVE: u8 = 0x11;
/// C->S `{want: [hash…], n?}`: assets the viewer needs now, most urgent first (visible ones);
/// `n`, the bytes it had received on this connection (one written before that is lost: sent
/// again; one written after is on its way).
pub const WANT: u8 = 0x12;
/// C->S `{n}`: bytes received so far on this connection (all frames). A viewer that sends it
/// gets bulk bytes (asset pieces, pieces of large frames) paced to about one round trip ahead
/// of anything else (see `pace`), so small frames never queue behind them.
pub const GOT: u8 = 0x13;
/// S->C `{missing: [hash…]}`: assets referenced that the server cannot supply. The viewer
/// stops waiting for them at once (as a browser on a load error): a stylesheet text that is
/// missing is an absent sheet.
pub const MISSING: u8 = 0x14;
pub const INPUT: u8 = 0x20;
pub const CONTROL_REQUEST: u8 = 0x21;
/// Server -> client: who holds control now (`{holder, you}`), sent to every viewer on change.
pub const CONTROL_GRANT: u8 = 0x22;
pub const CONTROL_RELEASE: u8 = 0x23;
/// Controller -> server: `{op: "navigate"|"back"|"forward"|"reload"|"stop", url?, s?}`.
pub const NAV: u8 = 0x24;
/// Server -> controller: `{s, ok, newDoc, from, url?, error?}`: navigation `s` to `url`
/// started (`newDoc`: a new document will arrive as a keyframe) or failed. `from`: the seq
/// published before it ran; only a commit with a later seq can be this navigation's.
pub const NAV_RESULT: u8 = 0x28;
/// Controller -> server: `{w, h}`, the viewer's size; the page's viewport follows it.
pub const VIEWPORT: u8 = 0x25;
/// S->C, to the controller: `{s, recv, disp}`: input `s` arrived and was dispatched (wall ms;
/// measurement only).
pub const INPUT_TIMING: u8 = 0x26;
/// S->C, to the controller, in seq order with state frames: `{s, seq}`: the state as of frame
/// `seq` (the next one; `null` = the current state) reflects every input up to `s`, including
/// the page's reaction within one rendering opportunity.
pub const ACK: u8 = 0x27;
/// Server -> viewer, `{dialog: {type, message, default, url} | null}`: the JS dialog the page
/// shows (browser UI, never in the DOM), so viewers draw it; the controller answers with an
/// `INPUT` `{k: "dialog", accept, text?}`. Sent on change and on join.
pub const DIALOG: u8 = 0x29;

/// JSON payloads at least this big are gzipped.
pub const GZIP_MIN: usize = 512;
/// Largest asset chunk per frame.
pub const CHUNK: usize = 64 * 1024;
pub const HEADER_LEN: usize = 5;

#[derive(Debug, Error)]
pub enum FrameError {
    #[error("frame shorter than its 5-byte header")]
    Short,
    #[error("bad payload: {0}")]
    Payload(String),
}

pub fn encode(ty: u8, seq: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.push(ty);
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Encodes a JSON payload, gzipped when it is at least [`GZIP_MIN`] bytes.
pub fn encode_json(ty: u8, seq: u32, value: &impl Serialize) -> Vec<u8> {
    let json = serde_json::to_vec(value).unwrap_or_default();
    encode_json_bytes(ty, seq, &json)
}

pub fn encode_json_bytes(ty: u8, seq: u32, json: &[u8]) -> Vec<u8> {
    if json.len() < GZIP_MIN {
        return encode(ty, seq, json);
    }
    let mut gz = GzEncoder::new(Vec::with_capacity(json.len() / 4), Compression::fast());
    let _ = gz.write_all(json);
    encode(ty, seq, &gz.finish().unwrap_or_default())
}

/// Splits a frame into `(type, seq, payload)`.
pub fn decode(frame: &[u8]) -> Result<(u8, u32, &[u8]), FrameError> {
    if frame.len() < HEADER_LEN {
        return Err(FrameError::Short);
    }
    let seq = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
    Ok((frame[0], seq, &frame[HEADER_LEN..]))
}

/// JSON text of a payload (gunzipped if needed), inflated within the file format's bound:
/// at most 64× the payload and 512 MiB (SCHEMA.md §1).
pub fn json_text(payload: &[u8]) -> Result<Vec<u8>, FrameError> {
    if payload.starts_with(&[0x1f, 0x8b]) {
        let limit = domcast_format::MAX_JSON_BYTES.min(domcast_format::MAX_INFLATE_RATIO * payload.len() as u64);
        let mut out = Vec::new();
        GzDecoder::new(payload)
            .take(limit + 1)
            .read_to_end(&mut out)
            .map_err(|e| FrameError::Payload(e.to_string()))?;
        if out.len() as u64 > limit {
            return Err(FrameError::Payload(format!("gzip payload inflates past {limit} B")));
        }
        Ok(out)
    } else {
        Ok(payload.to_vec())
    }
}

pub fn decode_json<T: for<'de> Deserialize<'de>>(payload: &[u8]) -> Result<T, FrameError> {
    serde_json::from_slice(&json_text(payload)?).map_err(|e| FrameError::Payload(e.to_string()))
}

/// Header of one `ASSET` chunk. `off`/`total` locate the chunk in the asset's bytes as sent,
/// which are encoded by `enc` (absent: identity; `"gzip"` for text-like mimes, as in files).
/// The hash is of the decoded bytes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetHeader {
    pub hash: String,
    pub mime: String,
    pub off: usize,
    pub total: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enc: Option<String>,
    /// These bytes stand in for the font `hash` until its whole file comes: its subset, version
    /// `sub` (a higher one replaces it). Not `hash`'s bytes: a viewer never caches or announces
    /// them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub: Option<u32>,
}

/// `ASSET` frame for `bytes[off..off+CHUNK]`.
pub fn asset_chunk(seq: u32, hash: &str, mime: &str, bytes: &[u8], off: usize) -> Vec<u8> {
    asset_chunk_sized(seq, hash, mime, None, None, bytes, off, CHUNK)
}

/// A piece of a large frame (`frame` is its full encoding).
pub fn frame_part(frame: &[u8], off: usize, size: usize) -> Vec<u8> {
    let seq = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
    let end = (off + size).min(frame.len());
    let mut p = Vec::with_capacity(8 + end - off);
    p.extend_from_slice(&(off as u32).to_le_bytes());
    p.extend_from_slice(&(frame.len() as u32).to_le_bytes());
    p.extend_from_slice(&frame[off..end]);
    encode(FRAME_PART, seq, &p)
}

#[allow(clippy::too_many_arguments)]
pub fn asset_chunk_sized(seq: u32, hash: &str, mime: &str, enc: Option<&str>, sub: Option<u32>, bytes: &[u8], off: usize, size: usize) -> Vec<u8> {
    let end = (off + size).min(bytes.len());
    let header = serde_json::to_vec(&AssetHeader {
        hash: hash.to_string(),
        mime: mime.to_string(),
        off,
        total: bytes.len(),
        enc: enc.map(String::from),
        sub,
    })
    .unwrap_or_default();
    let mut payload = Vec::with_capacity(4 + header.len() + end - off);
    payload.extend_from_slice(&(header.len() as u32).to_le_bytes());
    payload.extend_from_slice(&header);
    payload.extend_from_slice(&bytes[off..end]);
    encode(ASSET, seq, &payload)
}

pub fn decode_asset(payload: &[u8]) -> Result<(AssetHeader, &[u8]), FrameError> {
    if payload.len() < 4 {
        return Err(FrameError::Short);
    }
    let n = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
    let header = payload.get(4..4 + n).ok_or(FrameError::Short)?;
    let header: AssetHeader = serde_json::from_slice(header).map_err(|e| FrameError::Payload(e.to_string()))?;
    Ok((header, &payload[4 + n..]))
}

static ASSET_REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"dcast://a/([0-9a-f]{16})").unwrap());

/// Asset hashes a published batch refers to (`dcast://a/<hash>` anywhere, plus the assets of
/// `can`, `tile` and `aud` events, which name theirs by hash).
pub fn referenced_assets(json: &str, events: &[DcastEvent]) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = ASSET_REF.captures_iter(json).map(|c| c[1].to_string()).collect();
    for ev in events {
        match &ev.payload {
            EventPayload::Can(c) => {
                out.insert(c.asset.clone());
            }
            EventPayload::Tile(t) => out.extend(t.a.clone()),
            EventPayload::Aud(a) => {
                out.insert(a.a.clone());
            }
            _ => {}
        }
    }
    out
}

/// Handshake / control payloads.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Resume {
    /// Last seq the client applied (`None` on a first join).
    #[serde(rename = "lastSeq", default)]
    pub last_seq: Option<u32>,
    /// Asset hashes the client already has (its cache).
    #[serde(default)]
    pub have: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Have {
    #[serde(default)]
    pub have: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `<prefix>NAME<sep>0xNN;` lines of a source: the frame types it declares.
    fn frame_types(src: &str, prefix: &str, sep: &str) -> Vec<(String, u8)> {
        src.lines()
            .filter_map(|l| {
                let (name, id) = l.strip_prefix(prefix)?.split_once(sep)?;
                Some((name.to_string(), u8::from_str_radix(id.strip_prefix("0x")?.strip_suffix(';')?, 16).ok()?))
            })
            .collect()
    }

    /// Two messages with one id would each be read as the other, and nothing else would say so
    /// (two branches once both took 0x0A). Read from the sources, so a new type is covered.
    #[test]
    fn frame_types_are_unique_and_the_player_has_the_same() {
        let rust = frame_types(include_str!("frame.rs"), "pub const ", ": u8 = ");
        assert!(rust.contains(&("KF".into(), KF)) && rust.len() >= 25, "{rust:?}");
        let live = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packages/player/src/live.ts");
        let player = frame_types(&std::fs::read_to_string(live).expect(live), "const ", " = ");
        assert!(player.len() >= 24, "{player:?}");
        for all in [&rust, &player] {
            for (i, (name, id)) in all.iter().enumerate() {
                if let Some((other, _)) = all[..i].iter().find(|(_, o)| o == id) {
                    panic!("{name} and {other} are both {id:#04x}");
                }
            }
        }
        for t in &player {
            assert!(rust.contains(t), "the player's {} = {:#04x} is not frame.rs's", t.0, t.1);
        }
    }

    #[test]
    fn header_roundtrip_and_gzip_sniffing() {
        let small = encode_json(EVENTS, 7, &serde_json::json!([[1, "vp", {"w": 1, "h": 2, "dpr": 1.0}]]));
        let (ty, seq, p) = decode(&small).unwrap();
        assert_eq!((ty, seq), (EVENTS, 7));
        assert_eq!(p[0], b'[', "small JSON goes uncompressed");
        let big_text = "x".repeat(4000);
        let big = encode_json(KF, u32::MAX, &serde_json::json!({ "s": big_text }));
        let (ty, seq, p) = decode(&big).unwrap();
        assert_eq!((ty, seq), (KF, u32::MAX));
        assert_eq!(&p[..2], &[0x1f, 0x8b], "large JSON is gzipped");
        assert!(big.len() < 200);
        let v: serde_json::Value = decode_json(p).unwrap();
        assert_eq!(v["s"].as_str().unwrap().len(), 4000);
        assert!(decode(&[1, 2, 3]).is_err());
    }

    #[test]
    fn asset_chunks_reassemble() {
        let bytes: Vec<u8> = (0..(CHUNK * 2 + 10)).map(|i| (i % 251) as u8).collect();
        let mut got = vec![0u8; bytes.len()];
        let mut off = 0;
        let mut frames = 0;
        while off < bytes.len() {
            let f = asset_chunk(3, "0123456789abcdef", "image/png", &bytes, off);
            assert!(f.len() <= CHUNK + 200);
            let (ty, _, p) = decode(&f).unwrap();
            assert_eq!(ty, ASSET);
            let (h, data) = decode_asset(p).unwrap();
            assert_eq!((h.off, h.total, h.mime.as_str()), (off, bytes.len(), "image/png"));
            got[h.off..h.off + data.len()].copy_from_slice(data);
            off += data.len();
            frames += 1;
        }
        assert_eq!(frames, 3);
        assert_eq!(got, bytes);
    }

    #[test]
    fn finds_referenced_assets() {
        let json = r#"[[0,"mut",{"attr":[[3,"src","dcast://a/00112233445566aa"]]}],"url(\"dcast://a/ffeeddccbbaa9988\")"]"#;
        let refs = referenced_assets(json, &[]);
        assert_eq!(refs.into_iter().collect::<Vec<_>>(), vec!["00112233445566aa", "ffeeddccbbaa9988"]);
    }
}
