//! The structured timeline encoding (SCHEMA.md §1.1): it gives back the JSON byte for byte, and
//! stays within its bounds on malformed input.

use domcast_format::timeline::{decode, encode};
use domcast_format::{DcastArchive, FLAG_STRUCTURED, MAX_JSON_DEPTH, TimelineEncoding, document_json};
use std::path::{Path, PathBuf};

const CAP: u64 = 1 << 30;

fn round_trips(json: &str) -> Vec<u8> {
    let cols = encode(json.as_bytes()).unwrap_or_else(|| panic!("not encoded: {json}"));
    assert_eq!(String::from_utf8(decode(&cols, CAP).unwrap()).unwrap(), json);
    cols
}

/// Every recording in the repo, and those in `DOMCAST_RECORDINGS` (a directory), if set.
fn recordings() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut dirs: Vec<PathBuf> = ["crates", "packages", "site/public/rec", "bench"].iter().map(|d| root.join(d)).collect();
    dirs.extend(std::env::var_os("DOMCAST_RECORDINGS").map(PathBuf::from));
    let mut out = Vec::new();
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() && !["node_modules", "vendor", "target"].iter().any(|n| p.ends_with(n)) {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "dcast") {
                out.push(p);
            }
        }
    }
    out
}

#[test]
fn every_recording_keeps_its_json_in_both_encodings() {
    let files = recordings();
    assert!(files.len() > 15, "found only {}", files.len());
    for f in files {
        let bytes = std::fs::read(&f).unwrap();
        let Ok(json) = document_json(&bytes) else { continue };
        match encode(&json) {
            Some(cols) => assert!(decode(&cols, CAP).unwrap() == json, "{}", f.display()),
            // Only text with spaces between its tokens (a hand-made fixture) is not carried as it is.
            None => {
                let v: serde_json::Value = serde_json::from_slice(&json).unwrap();
                assert!(serde_json::to_vec(&v).unwrap().len() < json.len(), "{}: not encoded", f.display());
            }
        }
        let Ok(a) = DcastArchive::decode(&bytes) else { continue };
        let [s, j] = [TimelineEncoding::Structured, TimelineEncoding::Json].map(|e| a.encode_as(e).unwrap());
        let flag = |b: &[u8]| u32::from_le_bytes(b[12..16].try_into().unwrap()) & FLAG_STRUCTURED;
        assert_eq!((flag(&s), flag(&j)), (FLAG_STRUCTURED, 0), "{}", f.display());
        assert!(document_json(&s).unwrap() == document_json(&j).unwrap(), "{}", f.display());
        assert_eq!(DcastArchive::decode(&s).unwrap().encode_as(TimelineEncoding::Json).unwrap(), j, "{}", f.display());
    }
}

#[test]
fn unusual_json_round_trips() {
    // The cases and their bytes, also read by the player's decoder test: the encoding is fixed by
    // them. `UPDATE_TIMELINE_CASES=1` rewrites the file.
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/timeline-cases.json");
    let mut cases = Vec::new();
    for json in [
        "null", "[]", "{}", "0", r#""""#, r#"{"":""}"#,
        r#"[-0,-0.0,0.0,0.50,1e5,1E-7,1.0,-1.5,100000000000000,999999999999999999999,0.1234567,664.248779296875,-0.05,1e999]"#,
        r#"["\"","\\","\u0000\u001f","\ud800","é😀","\"k\\\""]"#,
        r##"{"\"":1,"#":2,"@a":3,"__proto__":{"__proto__":1},"0":[1,"x"],"a":1}"##,
        r#"["0123456789abcdef","dcast://a/0123456789abcdef","0123456789ABCDEF","dcast://a/","0123456789abcdef"]"#,
        r##"[[1,"div",{},[]],[1,"div",{},[]],[1,"div",{"a":1},[2]],[1.5,"x"],[-1,"x"],[2,"x"],[2,"x",null,{"a":"b"},"svg"],[3,"#s","open",[1],[[4,"#t","a"]]]]"##,
        // Children first seen inside a copied node; ids that go back.
        r##"[[9,"a",{},[[5,"b"],[7,"b"]]],[9,"a",{},[[5,"b"],[7,"b"]]],[8,"a",{},[[7,"b"],[5,"b"]]]]"##,
    ] {
        cases.push(serde_json::json!({ "json": json, "columns": hex::encode(round_trips(json)) }));
    }
    let text = serde_json::to_string_pretty(&cases).unwrap() + "\n";
    if std::env::var_os("UPDATE_TIMELINE_CASES").is_some() { std::fs::write(&path, &text).unwrap() }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "the bytes changed: files already written would not decode");
    for json in ["", " 1", "[1, 2]", "{\"a\":1,}", "[1", "\"a", "tru", "1 "] {
        assert!(encode(json.as_bytes()).is_none(), "{json:?}");
    }
}

#[test]
fn a_restated_keyframe_costs_a_few_bytes() {
    let kids: String = (3..500).map(|i| format!(",[{i},\"p\",{{\"class\":\"c{i}\"}},[]]")).collect();
    let tree = format!("[1,\"#doc\",{{}},[[2,\"html\"]{kids}]]");
    let one = round_trips(&format!("[{tree}]")).len();
    let many = round_trips(&format!("[{}]", vec![tree.as_str(); 100].join(","))).len();
    assert!(many < one + 500, "{one} B once, {many} B 100 times");
}

#[test]
fn deep_documents_round_trip_on_a_small_stack() {
    let n = domcast_format::MAX_DOM_DEPTH;
    let json = (1..=n).map(|i| format!("[{i},\"div\",{{}},[")).collect::<String>() + &"]]".repeat(n);
    std::thread::Builder::new().stack_size(256 << 10).spawn(move || { round_trips(&json); }).unwrap().join().unwrap();
}

fn varint(mut v: u64) -> Vec<u8> {
    let mut b = Vec::new();
    while v > 127 { b.push(v as u8 | 128); v >>= 7 }
    b.push(v as u8);
    b
}

fn file(size: u64, cols: &[&[u8]]) -> Vec<u8> {
    let mut b = [varint(size), varint(cols.len() as u64)].concat();
    cols.iter().for_each(|c| b.extend(varint(c.len() as u64)));
    cols.iter().for_each(|c| b.extend(*c));
    b
}

#[test]
fn malformed_columns_fail_within_their_bounds() {
    // Declared size: over the caller's limit, and over or under what the columns hold.
    let ok = file(4, &[b"", b"", &[0]]);
    assert_eq!(decode(&ok, 4).unwrap(), b"null");
    assert!(decode(&ok, 3).is_err());
    assert!(decode(&file(3, &[b"", b"", &[0]]), CAP).is_err());
    assert!(decode(&file(5, &[b"", b"", &[0]]), CAP).is_err());
    // A huge declared size allocates nothing by itself.
    assert!(decode(&file(CAP, &[b"", b"", &[0]]), CAP).is_err());
    // An array of 2^50 elements, a shape of 2^50 names, a missing string, node, shape and head.
    let huge = varint(1 << 50);
    for cols in [
        vec![&b""[..], b"", &[6], &huge],
        vec![b"", b"", &[15], &huge],
        vec![b"", b"", &[3], &[9]],
        vec![b"", b"", &[7], &[0], &[0]],
        vec![b"", b"", &[7], &[5], &[0]],
        vec![b"", b"", &[40]],
        vec![b"abc", b"", &[4]],
        vec![b"", b"", &[8], &[255; 12]],
        vec![b"", b""],
        vec![b""],
        vec![],
    ] {
        assert!(decode(&file(1 << 20, &cols), CAP).is_err(), "{cols:?}");
    }
    // Arrays nested past the depth limit: refused before the stack is at risk.
    // [[[...]]]: each level is context "", "0", "00", ... so one kind and one length column each.
    let levels = MAX_JSON_DEPTH + 8;
    let cols: Vec<&[u8]> = [&b""[..], b""].into_iter().chain((0..levels).flat_map(|_| [&[6u8][..], &[1u8][..]])).collect();
    assert_eq!(decode(&file(1 << 20, &cols), CAP).unwrap_err().code(), "JSON_TOO_DEEP");
    // Every prefix, and every single-byte change, of a real one ends in a result.
    let good = round_trips(r##"[0,"kf",{"tree":[1,"a",{"b":"c"},[[2,"#t","x"],[3,"#t","x"]]],"x":0.25,"y":664.248779296875},[1,"a",{"b":"c"},[[2,"#t","x"],[3,"#t","x"]]]]"##);
    for i in 0..good.len() {
        assert!(decode(&good[..i], CAP).is_err(), "prefix {i}");
        for x in [0u8, 1, 127, 128, 255] {
            let mut b = good.clone();
            b[i] = x;
            if let Ok(out) = decode(&b, 1 << 16) { assert!(out.len() <= 1 << 16) }
        }
    }
}

/// Random damage to real columns: every result is an error or JSON within the declared size, soon.
/// Run it in a container, not on a workstation: `cargo test --release -p domcast-format --test
/// timeline fuzz -- --ignored` (`FUZZ_SECONDS`, default 60).
#[test]
#[ignore = "fuzzing: run in a container"]
fn fuzz_damaged_columns() {
    let secs = std::env::var("FUZZ_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
    let seeds: Vec<Vec<u8>> = recordings().iter().filter_map(|f| encode(&document_json(&std::fs::read(f).ok()?).ok()?)).collect();
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move |n: usize| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x % n.max(1) as u64) as usize };
    let start = std::time::Instant::now();
    let (mut runs, mut decoded, mut slowest) = (0u64, 0u64, 0u128);
    while start.elapsed().as_secs() < secs {
        let mut b = seeds[rnd(seeds.len())].clone();
        for _ in 0..1 + rnd(8) {
            let i = rnd(b.len());
            // The header and the small columns (kinds, shapes, heads) are where structure is.
            let i = if rnd(2) == 0 { i } else { rnd(b.len().min(600)) };
            match rnd(5) {
                0 => b[i] = rnd(256) as u8,
                1 => b[i] ^= 1 << rnd(8),
                2 => { b.remove(i); }
                3 => b.insert(i, [0, 1, 6, 7, 127, 128, 255][rnd(7)]),
                _ => { let j = rnd(b.len()); b.swap(i, j) }
            }
        }
        let t = std::time::Instant::now();
        if let Ok(out) = decode(&b, 64 << 20) {
            assert!(out.len() <= 64 << 20);
            decoded += 1;
        }
        slowest = slowest.max(t.elapsed().as_millis());
        runs += 1;
    }
    println!("{runs} runs, {decoded} still decoded, slowest {slowest} ms");
    assert!(slowest < 2000, "a decode took {slowest} ms");
}
