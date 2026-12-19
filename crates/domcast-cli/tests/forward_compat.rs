//! M11: a file from a newer writer (an event code and object fields this version does not know)
//! keeps those parts, as written, through every rewrite (SCHEMA.md §4.3).

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../domcast-opt/tests/fixtures/site-todo.dcast");

fn read_json(path: &Path) -> (Value, u32, Vec<u8>) {
    let b = std::fs::read(path).unwrap();
    let meta_len = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
    let flags = u32::from_le_bytes(b[12..16].try_into().unwrap());
    let mut json = String::new();
    GzDecoder::new(&b[16..16 + meta_len]).read_to_string(&mut json).unwrap();
    (serde_json::from_str(&json).unwrap(), flags, b[16 + meta_len..].to_vec())
}

fn write_json(path: &Path, doc: &Value, flags: u32, pack: &[u8]) {
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(serde_json::to_string(doc).unwrap().as_bytes()).unwrap();
    let gz = gz.finish().unwrap();
    let mut out = b"DCAST\x01\x00\x00".to_vec();
    out.extend_from_slice(&(gz.len() as u32).to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&gz);
    out.extend_from_slice(pack);
    std::fs::write(path, out).unwrap();
}

fn domcast(args: &[&str]) {
    let out = Command::new(env!("CARGO_BIN_EXE_domcast")).args(args).output().unwrap();
    assert!(out.status.success(), "domcast {args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

const UNKNOWN_EVENT: &str = r#"{"epoch":0,"id":7,"sig":{"nested":[1,2.5,"x"]},"note":"from the future"}"#;

/// The fixture as a newer writer would write it: an unknown event code, and unknown fields on the
/// document, its metadata, an asset entry, the first keyframe's frame and a `ptr`/`mut` payload.
fn newer_writer_file(path: &Path) {
    let (mut doc, flags, pack) = read_json(Path::new(FIXTURE));
    doc["future"] = json!({ "a": 1 });
    doc["meta"]["futureMeta"] = json!("meta-from-the-future");
    let key = doc["assets"].as_object().unwrap().keys().next().unwrap().clone();
    doc["assets"][&key]["futureAsset"] = json!(true);
    let events = doc["events"].as_array_mut().unwrap();
    events[0][2]["frame"]["futureFrame"] = json!([3]);
    events[0][2]["futureKf"] = json!(1);
    let i = events.iter().position(|e| e[1] == "mut").expect("a mut");
    events[i][2]["futureMut"] = json!({ "k": "v" });
    let t = events[i][0].clone();
    events.insert(i + 1, json!([t, "zzz", serde_json::from_str::<Value>(UNKNOWN_EVENT).unwrap()]));
    write_json(path, &doc, flags, &pack);
}

/// The parts a newer writer added are all there, unchanged.
fn assert_kept(path: &Path, what: &str) {
    let (doc, _, _) = read_json(path);
    assert_eq!(doc["future"], json!({ "a": 1 }), "{what}: document field");
    assert_eq!(doc["meta"]["futureMeta"], json!("meta-from-the-future"), "{what}: meta field");
    assert!(doc["assets"].as_object().unwrap().values().any(|a| a["futureAsset"] == json!(true)), "{what}: asset field");
    let events = doc["events"].as_array().unwrap();
    assert_eq!(events[0][2]["frame"]["futureFrame"], json!([3]), "{what}: frame field");
    assert_eq!(events[0][2]["futureKf"], json!(1), "{what}: kf field");
    assert!(events.iter().any(|e| e[1] == "mut" && e[2]["futureMut"] == json!({ "k": "v" })), "{what}: mut field");
    let unknown: Vec<&Value> = events.iter().filter(|e| e[1] == "zzz").collect();
    assert_eq!(unknown.len(), 1, "{what}: the unknown event");
    assert_eq!(unknown[0][2], serde_json::from_str::<Value>(UNKNOWN_EVENT).unwrap(), "{what}: its payload");
    let ts: Vec<u64> = events.iter().map(|e| e[0].as_u64().unwrap()).collect();
    assert!(ts.windows(2).all(|w| w[0] <= w[1]), "{what}: events in order");
}

#[test]
fn a_newer_writers_file_keeps_what_this_version_does_not_know_through_every_rewrite() {
    let tmp = TempDir::new().unwrap();
    let p = |n: &str| tmp.path().join(n).to_str().unwrap().to_string();
    newer_writer_file(Path::new(&p("new.dcast")));
    assert_kept(Path::new(&p("new.dcast")), "input");

    domcast(&["verify", &p("new.dcast"), "--json"]);
    domcast(&["opt", &p("new.dcast"), "-o", &p("opt.dcast"), "--json"]);
    assert_kept(Path::new(&p("opt.dcast")), "opt");
    domcast(&["patch", &p("new.dcast"), "-o", &p("patch.dcast"), "--redact-regex", "nothing-matches-[0-9]{40}", "--json"]);
    assert_kept(Path::new(&p("patch.dcast")), "patch");
    domcast(&["annotate", &p("patch.dcast"), "add", "--at", "0ms", "--text", "hi", "--in-place", "--json"]);
    assert_kept(Path::new(&p("patch.dcast")), "annotate");
    domcast(&["edit", &p("new.dcast"), "-o", &p("edit.dcast"), "--speed", "2x", "--json"]);
    assert_kept(Path::new(&p("edit.dcast")), "edit");
    let (orig, _, _) = read_json(Path::new(&p("new.dcast")));
    let (sped, _, _) = read_json(Path::new(&p("edit.dcast")));
    let t_of = |d: &Value| d["events"].as_array().unwrap().iter().find(|e| e[1] == "zzz").unwrap()[0].as_u64().unwrap();
    assert_eq!(t_of(&sped), t_of(&orig) / 2, "moved with the timeline");

    domcast(&["concat", &p("new.dcast"), &p("new.dcast"), "-o", &p("concat.dcast"), "--json"]);
    let (doc, _, _) = read_json(Path::new(&p("concat.dcast")));
    let unknown: Vec<&Value> = doc["events"].as_array().unwrap().iter().filter(|e| e[1] == "zzz").collect();
    assert_eq!(unknown.len(), 2, "concat keeps both");
    assert!(unknown.iter().all(|e| e[2] == serde_json::from_str::<Value>(UNKNOWN_EVENT).unwrap()));
}

/// A text rule reaches strings this version does not know too (a newer writer's event can hold
/// what the person redacts).
#[test]
fn redaction_reaches_unknown_events_and_fields() {
    let tmp = TempDir::new().unwrap();
    let p = |n: &str| tmp.path().join(n).to_str().unwrap().to_string();
    newer_writer_file(Path::new(&p("new.dcast")));
    domcast(&["patch", &p("new.dcast"), "-o", &p("patch.dcast"), "--redact-regex", "from.the.future", "--json"]);
    let (doc, _, _) = read_json(Path::new(&p("patch.dcast")));
    let text = doc.to_string();
    assert!(!text.contains("from the future"), "{text}");
    assert_ne!(doc["meta"]["futureMeta"], json!("meta-from-the-future"));
}
