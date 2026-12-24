//! Malformed files fail fast in bounded memory (SCHEMA.md §1, "Decode limits"): a gzip asset
//! bomb, a trailer that under-declares, asset table entries that share bytes, ranges out of the
//! pack, and a file whose assets together pass the inflate cap. The fixtures are generated here.
//!
//! The allocator below counts live bytes and refuses past 256 MiB, so a decoder that inflates
//! without bound aborts this test instead of taking the machine's memory.

use domcast_format::{DcastArchive, DcastError, MAGIC};
use flate2::{Compress, Compression, FlushCompress};
use serde_json::{Value, json};
use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

struct Capped;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
const CEILING: usize = 256 << 20;

fn reserve(n: usize) -> bool {
    let now = LIVE.fetch_add(n, SeqCst) + n;
    if now > CEILING {
        LIVE.fetch_sub(n, SeqCst);
        return false;
    }
    PEAK.fetch_max(now, SeqCst);
    true
}

unsafe impl GlobalAlloc for Capped {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if !reserve(l.size()) {
            return std::ptr::null_mut();
        }
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), SeqCst);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        if !reserve(new) {
            return std::ptr::null_mut();
        }
        let q = unsafe { System.realloc(p, l, new) };
        LIVE.fetch_sub(if q.is_null() { new } else { l.size() }, SeqCst);
        q
    }
}

#[global_allocator]
static A: Capped = Capped;

/// A gzip member of `mib` MiB of zeros (about 1 KiB stored per MiB) whose trailer declares
/// `isize` bytes. Each MiB is one fully flushed deflate block, so the block repeats as is.
fn zero_bomb(mib: usize, isize: u32) -> Vec<u8> {
    let mut c = Compress::new(Compression::best(), false);
    let mut block = Vec::with_capacity(64 << 10);
    c.compress_vec(&vec![0u8; 1 << 20], &mut block, FlushCompress::Full).unwrap();
    assert_eq!(c.total_in(), 1 << 20);
    let mut end = Vec::with_capacity(64);
    c.compress_vec(&[], &mut end, FlushCompress::Finish).unwrap();
    let mut gz = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    for _ in 0..mib {
        gz.extend_from_slice(&block);
    }
    gz.extend_from_slice(&end);
    gz.extend_from_slice(&0u32.to_le_bytes()); // CRC: never reached by a bounded reader
    gz.extend_from_slice(&isize.to_le_bytes());
    gz
}

fn gzip(raw: &[u8]) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(raw).unwrap();
    gz.finish().unwrap()
}

/// A `.dcast` with the given asset table over the given pack.
fn file(assets: Value, pack: &[u8]) -> Vec<u8> {
    let doc = json!({
        "v": 1,
        "meta": {
            "createdAt": "2026-12-22T00:00:00Z", "generator": "test", "title": "t", "url": "https://example.test/",
            "viewport": { "w": 800, "h": 600, "dpr": 1 }, "colorScheme": "light", "durationMs": 0, "pages": []
        },
        "assets": assets,
        "events": []
    });
    let meta = gzip(&serde_json::to_vec(&doc).unwrap());
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&(meta.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&meta);
    out.extend_from_slice(pack);
    out
}

fn entry(off: u64, len: u64, gz: bool) -> Value {
    let mut e = json!({ "off": off, "len": len, "mime": "image/svg+xml" });
    if gz {
        e["enc"] = json!("gzip");
    }
    e
}

/// Decodes with `cap`, returning the error, and checks it came within 2 s and 16 MiB.
fn reject(bytes: &[u8], cap: u64) -> DcastError {
    let before = LIVE.load(SeqCst);
    PEAK.store(before, SeqCst);
    let t = Instant::now();
    let r = DcastArchive::decode_with_limit(bytes, cap);
    let (took, peak) = (t.elapsed(), PEAK.load(SeqCst) - before);
    let e = r.map(|_| ()).expect_err("malformed file must not decode");
    assert!(took < Duration::from_secs(2), "{e}: took {took:?}");
    assert!(peak < 16 << 20, "{e}: peaked at {peak} B");
    e
}

const CAP: u64 = 512 << 20;
const KEY: &str = "0123456789abcdef";

/// LIVE and PEAK count the whole process: these tests take turns, or one measures the other.
static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn malformed_files_fail_fast_in_bounded_memory() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    // A 1 MiB gzip asset that inflates to 1 GiB, trailer honest: rejected before inflating.
    let bomb = zero_bomb(1024, 1 << 30);
    assert!(bomb.len() < 1_100_000, "{}", bomb.len());
    let e = reject(&file(json!({ KEY: entry(0, bomb.len() as u64, true) }), &bomb), CAP);
    assert_eq!(e.code(), "INVALID_DCAST", "{e}");
    assert!(matches!(e, DcastError::AssetInflateLimit { declared: 1_073_741_824, .. }), "{e}");

    // The same stream with a trailer that under-declares (1 MiB): inflation stops one byte past it.
    let liar = zero_bomb(1024, 1 << 20);
    let e = reject(&file(json!({ KEY: entry(0, liar.len() as u64, true) }), &liar), CAP);
    assert!(matches!(e, DcastError::AssetInflateLimit { declared: 1_048_577, limit: 1_048_576, .. }), "{e}");

    // 1,000 keys on the same bytes (1 TiB of inflate): rejected before any inflate.
    let table: serde_json::Map<String, Value> =
        (0..1000).map(|i| (format!("{i:016x}"), entry(0, bomb.len() as u64, true))).collect();
    let e = reject(&file(Value::Object(table), &bomb), CAP);
    assert_eq!(e.code(), "ASSET_RANGE_OVERLAP", "{e}");

    // A partial overlap of two identity assets is malformed too.
    let pack = vec![7u8; 20];
    let e = reject(&file(json!({ "000000000000000a": entry(0, 10, false), "000000000000000b": entry(5, 10, false) }), &pack), CAP);
    assert!(matches!(&e, DcastError::AssetRangeOverlap { key, other, .. } if key == "000000000000000b" && other == "000000000000000a"), "{e}");

    // Out of the pack, or an offset that overflows.
    for (off, len) in [(15, 10), (21, 0), (u64::MAX, 1), (0, u64::MAX)] {
        let e = reject(&file(json!({ KEY: entry(off, len, false) }), &pack), CAP);
        assert_eq!(e.code(), "ASSET_OUT_OF_BOUNDS", "({off}, {len}): {e}");
    }

    // Every asset fits 64× its stored size, but together they pass the file's cap.
    let mut seed = 1u32;
    let raw: Vec<u8> = (0..256 << 10)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            b"abcd"[(seed >> 30) as usize]
        })
        .collect();
    let one = gzip(&raw);
    assert!(one.len() * 64 > raw.len());
    let pack = [one.clone(), one.clone(), one.clone()].concat();
    let n = one.len() as u64;
    let three = file(json!({ "000000000000000a": entry(0, n, true), "000000000000000b": entry(n, n, true), "000000000000000c": entry(2 * n, n, true) }), &pack);
    let e = reject(&three, 5 * raw.len() as u64 / 2 + 4096);
    assert!(matches!(e, DcastError::AssetInflateLimit { .. }), "{e}");
    let ok = DcastArchive::decode(&three).unwrap();
    assert_eq!(ok.assets.len(), 3);
    assert!(ok.assets.values().all(|a| *a == raw));

    // Adjacent ranges and an empty asset at a boundary are fine.
    let pack = vec![7u8; 20];
    let ok = DcastArchive::decode(&file(json!({ "000000000000000a": entry(0, 10, false), "000000000000000b": entry(10, 10, false), "000000000000000c": entry(10, 0, false) }), &pack)).unwrap();
    assert_eq!(ok.assets["000000000000000c"], Vec::<u8>::new());
}

/// What `encode` writes always reads back: JSON or an asset that compresses past the readers'
/// 64× ratio is stored uncompressed instead (found by fuzzing).
#[test]
fn what_encode_writes_always_decodes() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\">{}</svg>", "<g/>".repeat(200_000));
    let hash = DcastArchive::asset_hash(svg.as_bytes());
    let mark = r#",[1,"mark",{"name":"same"}]"#.repeat(50_000);
    let json = format!(
        r##"{{"v":1,"meta":{{"createdAt":"2026-12-22T00:00:00Z","generator":"t","title":"t","url":"https://example.test/","viewport":{{"w":800,"h":600,"dpr":1}},"colorScheme":"light","durationMs":1,"pages":[]}},"assets":{{}},"events":[[0,"kf",{{"epoch":0,"frame":{{"url":"https://example.test/","title":"t","vp":{{"w":800,"h":600,"dpr":1}},"scroll":[0,0],"sheets":[],"tree":[0,"#doc",{{}},[[1,"img",{{"src":"dcast://a/{hash}"}},[]]]]}}}}]{mark}]}}"##
    );
    let mut archive = DcastArchive::new(domcast_format::parse_document(json.as_bytes()).unwrap());
    archive.add_asset(svg.clone().into_bytes(), "image/svg+xml", None);
    let bytes = archive.encode().unwrap();
    let back = DcastArchive::decode(&bytes).expect("encode's output decodes");
    assert_eq!(back.assets[&hash], svg.as_bytes());
    assert_eq!(back.doc.assets[&hash].enc, None, "stored as is: gzip would pass 64×");
    assert_eq!(back.doc.events.len(), 50_001);
}
