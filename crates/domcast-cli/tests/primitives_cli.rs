//! `domcast diff`, `domcast annotate` and `domcast export --at`: JSON output and exit codes.

use domcast_format::{DcastArchive, DcastDocument};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

fn write_rec(dir: &Path, name: &str, items: &[&str]) -> PathBuf {
    let lis: Vec<Value> = items
        .iter()
        .enumerate()
        .map(|(i, t)| json!([20 + i * 2, "li", {}, [[21 + i * 2, "#t", t]]]))
        .collect();
    let tree = json!([1, "#doc", {}, [[2, "#d", "html"], [3, "html", {}, [[4, "head", {}, []], [5, "body", {}, [[10, "ul", {"id": "list"}, lis]]]]]]]);
    let doc: DcastDocument = serde_json::from_value(json!({
        "v": 1,
        "meta": {"createdAt": "2026-12-21T00:00:00Z", "generator": "t", "title": "List", "url": "https://a.test/",
                 "viewport": {"w": 800, "h": 600, "dpr": 1}, "colorScheme": "light", "durationMs": 4000, "pages": []},
        "assets": {},
        "events": [[0, "kf", {"epoch": 0, "frame": {"url": "https://a.test/", "title": "List", "vp": {"w": 800, "h": 600, "dpr": 1}, "scroll": [0, 0], "sheets": [], "tree": tree}}]]
    }))
    .unwrap();
    let path = dir.join(name);
    std::fs::write(&path, DcastArchive::new(doc).encode().unwrap()).unwrap();
    path
}

fn run(args: &[&str]) -> (i32, Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_domcast")).arg("--json").args(args).output().unwrap();
    let v = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (out.status.code().unwrap_or(-1), v)
}

#[test]
fn diff_json_and_exit_codes() {
    let dir = tempfile::tempdir().unwrap();
    let a = write_rec(dir.path(), "a.dcast", &["Milk", "Dog", "Report"]);
    let b = write_rec(dir.path(), "b.dcast", &["Milk", "Report", "Call"]);
    let (a, b) = (a.to_str().unwrap(), b.to_str().unwrap());

    let (code, v) = run(&["diff", a, b]);
    assert_eq!(code, 0);
    assert_eq!(v["identical"], false);
    assert_eq!(v["summary"]["removed"], 1, "{v}");
    assert_eq!(v["summary"]["added"], 1, "{v}");
    assert_eq!(v["changes"][0]["path"], "html > body > ul#list > li:nth-of-type(2)");

    let (code, v) = run(&["diff", a, a]);
    assert_eq!((code, v["identical"].clone()), (0, json!(true)));

    let (code, v) = run(&["diff", a, b, "--max-changes", "1"]);
    assert_eq!((code, v["truncated"].clone(), v["changes"].as_array().unwrap().len()), (0, json!(true), 1));

    let (code, v) = run(&["diff", a, b, "--at-b", "9s"]);
    assert_eq!((code, v["error"]["code"].clone()), (2, json!("INVALID_TIMESTAMP")));
    let (code, _) = run(&["diff", a, "missing.dcast"]);
    assert_eq!(code, 3);
}

#[test]
fn annotate_add_list_rm_and_inspect() {
    let dir = tempfile::tempdir().unwrap();
    let rec = write_rec(dir.path(), "r.dcast", &["One"]);
    let rec = rec.to_str().unwrap();
    let out = dir.path().join("out.dcast");
    let out = out.to_str().unwrap();

    let (code, v) = run(&["annotate", rec, "add", "--at", "1s", "--text", "x"]);
    assert_eq!((code, v["error"]["code"].clone()), (2, json!("OUTPUT_REQUIRED")));

    let (code, v) = run(&["annotate", rec, "add", "--at", "1s", "--dur", "500ms", "--kind", "callout", "--text", "Look", "--target", "n20", "-o", out]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["annotation"]["id"], "a1");
    assert_eq!(v["annotation"]["target"]["id"], 20);

    let (code, _) = run(&["annotate", rec, "add", "--at", "1s", "--text", "x", "-o", out]);
    assert_eq!(code, 4, "output exists without --force");
    let (code, v) = run(&["annotate", out, "add", "--at", "2s", "--kind", "chapter", "--text", "Ch", "--meta", "{\"n\":1}", "--in-place"]);
    assert_eq!((code, v["annotation"]["id"].clone()), (0, json!("a2")));
    let (code, v) = run(&["annotate", out, "add", "--at", "1s", "--text", "x", "--target", "n999", "--dry-run"]);
    assert_eq!((code, v["error"]["code"].clone()), (3, json!("NODE_NOT_FOUND")));
    let (code, _) = run(&["annotate", out, "add", "--at", "1s", "--text", "x", "--kind", "popup", "--dry-run"]);
    assert_eq!(code, 2);

    let (code, v) = run(&["annotate", out, "list", "--kind", "chapter"]);
    assert_eq!((code, v.as_array().unwrap().len()), (0, 1));
    let (_, v) = run(&["inspect", out]);
    assert_eq!(v["annotations"].as_array().unwrap().len(), 2);

    let (code, v) = run(&["annotate", out, "rm", "a1", "--in-place"]);
    assert_eq!((code, v["removed"][0]["id"].clone()), (0, json!("a1")));
    let (code, _) = run(&["annotate", out, "rm", "a1", "--in-place"]);
    assert_eq!(code, 3);
}

#[test]
fn export_at_writes_a_frozen_page() {
    let dir = tempfile::tempdir().unwrap();
    let rec = write_rec(dir.path(), "r.dcast", &["Frozen"]);
    let rec = rec.to_str().unwrap();
    let html = dir.path().join("page.html");
    let html_s = html.to_str().unwrap();

    let (code, v) = run(&["export", rec, "--at", "2s", "-o", html_s]);
    assert_eq!(code, 0, "{v}");
    assert_eq!((v["format"].clone(), v["t_ms"].clone()), (json!("html-frozen"), json!(2000)));
    let page = std::fs::read_to_string(&html).unwrap();
    assert!(page.contains("Content-Security-Policy") && page.contains("<li>Frozen</li>") && !page.contains("<script"));

    let (code, v) = run(&["export", rec, "--at", "1s", "--viewport", "390x844", "--theme", "dark", "-o", html_s, "--force"]);
    assert_eq!((code, v["retargeted"].clone(), v["viewport"].clone()), (0, json!(true), json!([390, 844])));

    let (code, _) = run(&["export", rec, "--at", "1s", "-o", html_s]);
    assert_eq!(code, 4);
    let (code, v) = run(&["export", rec, "--at", "1s", "-o", dir.path().join("x.mp4").to_str().unwrap()]);
    assert_eq!((code, v["error"]["code"].clone()), (2, json!("UNSUPPORTED_FLAG")));
    let (code, _) = run(&["export", rec, "--at", "9s", "-o", dir.path().join("late.html").to_str().unwrap()]);
    assert_eq!(code, 2);
    let (code, _) = run(&["export", rec, "--theme", "sepia", "-o", dir.path().join("t.html").to_str().unwrap()]);
    assert_eq!(code, 2);

    // Player bundle with the experimental retarget embeds a rewritten recording.
    use base64::Engine;
    let bundle = dir.path().join("bundle.html");
    let (code, _) = run(&["export", rec, "--viewport", "390x844", "--theme", "dark", "-o", bundle.to_str().unwrap()]);
    assert_eq!(code, 0);
    let b = std::fs::read_to_string(&bundle).unwrap();
    let b64 = b.split("var b64 = \"").nth(1).unwrap().split('"').next().unwrap();
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).unwrap();
    let doc = DcastArchive::decode(&bytes).unwrap().doc;
    assert_eq!((doc.meta.viewport.w, doc.meta.viewport.h), (390, 844));
    assert_eq!(doc.meta.color_scheme, domcast_format::ColorScheme::Dark);
}
