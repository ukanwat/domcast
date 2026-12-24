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
    assert_eq!((code, v["annotations"].as_array().unwrap().len()), (0, 1));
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

#[test]
fn mcp_exposes_diff_and_annotate() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let a = write_rec(dir.path(), "a.dcast", &["Milk", "Dog"]);
    let b = write_rec(dir.path(), "b.dcast", &["Milk"]);
    let out = dir.path().join("ann.dcast");
    let calls = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "diff", "arguments": {"a": a, "b": b}}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "annotate", "arguments": {
            "file": a, "action": "add", "at": "1s", "text": "mail bob@corp.io", "kind": "callout", "out": out}}}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "annotate", "arguments": {"file": out, "action": "list"}}}),
        json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "patch", "arguments": {
            "file": out, "in_place": true, "replace": ["preset:pii=[REDACTED]"], "verify_no_pii": true}}}),
        json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "annotate", "arguments": {"file": out, "action": "rm", "ids": ["a1"], "in_place": true}}}),
    ];
    // Tool paths are confined to the MCP workspace (M16): the recordings live in `dir`.
    let mut child = Command::new(env!("CARGO_BIN_EXE_domcast"))
        .arg("mcp")
        .env("DOMCAST_MCP_ROOT", dir.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        for c in &calls {
            writeln!(stdin, "{c}").unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    let replies: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let names: Vec<&str> = replies[0]["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"diff") && names.contains(&"annotate"), "{names:?}");
    let diff = &replies[1]["result"];
    assert_eq!((diff["isError"].clone(), diff["structuredContent"]["summary"]["removed"].clone()), (json!(false), json!(1)));
    assert_eq!(replies[2]["result"]["structuredContent"]["annotation"]["id"], "a1");
    assert_eq!(replies[3]["result"]["structuredContent"]["annotations"][0]["text"], "mail bob@corp.io");
    assert_eq!(replies[4]["result"]["isError"], false, "{}", replies[4]);
    let doc = DcastArchive::decode(&std::fs::read(&out).unwrap()).unwrap().doc;
    assert!(doc.annotations.is_empty(), "removed by the last call");
    assert_eq!(replies[5]["result"]["structuredContent"]["removed"][0]["text"], "mail [REDACTED]");
}

#[test]
fn verify_no_pii_sees_encoded_and_typed_values() {
    let dir = tempfile::tempdir().unwrap();
    let tree = json!([1, "#doc", {}, [[3, "html", {}, [[5, "body", {}, [
        [10, "a", {"href": "/login?prefill_email=jane.doe%40example.com"}, [[11, "#t", "Sign in"]]],
        [12, "input", {"name": "full_name"}, []]
    ]]]]]]);
    let events: Vec<Value> = std::iter::once(json!([0, "kf", {"epoch": 0, "frame": {"url": "https://a.test/", "title": "R",
        "vp": {"w": 800, "h": 600, "dpr": 1}, "scroll": [0, 0], "sheets": [], "tree": tree}}]))
        .chain((1..="Jane Doe".len()).map(|n| json!([100 * n as u64, "inp", {"epoch": 0, "id": 12, "val": &"Jane Doe"[..n]}])))
        .collect();
    let doc: DcastDocument = serde_json::from_value(json!({
        "v": 1,
        "meta": {"createdAt": "2026-12-21T00:00:00Z", "generator": "t", "title": "R", "url": "https://a.test/",
                 "viewport": {"w": 800, "h": 600, "dpr": 1}, "colorScheme": "light", "durationMs": 2000, "pages": []},
        "assets": {}, "events": events
    }))
    .unwrap();
    let input = dir.path().join("reg.dcast");
    std::fs::write(&input, DcastArchive::new(doc).encode().unwrap()).unwrap();
    let (input, out) = (input.to_str().unwrap(), dir.path().join("out.dcast"));
    let out = out.to_str().unwrap();

    // The percent-encoded email is found even with no text rule.
    let (code, v) = run(&["patch", input, "-o", out, "--redact", "#none", "--verify-no-pii"]);
    assert_eq!((code, v["error"]["code"].clone()), (6, json!("PII_DETECTED")), "{v}");
    // The documented example: the run's own replacement may be an email, any other may not.
    let (code, v) = run(&["patch", input, "-o", out, "--replace", "re:/jane[^@ ]*@[a-z.]+/=alex@example.com", "--redact-regex", "Jane Doe", "--verify-no-pii"]);
    assert_eq!(code, 0, "{v}");
    let json = serde_json::to_string(&DcastArchive::decode(&std::fs::read(out).unwrap()).unwrap().doc).unwrap();
    assert!(json.contains("alex@example.com") && !json.contains("jane"), "{json}");
    let (code, _) = run(&["patch", out, "-o", out, "--force", "--redact", "#none", "--verify-no-pii"]);
    assert_eq!(code, 6, "a later run did not write it");
    std::fs::remove_file(out).unwrap();
    // With rules for both, every typed prefix and encoded copy goes, and verification (PII plus
    // the run's own patterns, over every normalised view) passes.
    let (code, _) = run(&["patch", input, "-o", out, "--redact-regex", r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}", "--redact-regex", "Jane Doe", "--verify-no-pii"]);
    assert_eq!(code, 0);
    let patched = DcastArchive::decode(&std::fs::read(out).unwrap()).unwrap();
    let json = serde_json::to_string(&patched.doc).unwrap();
    assert!(!json.contains("jane") && !json.contains("Jane") && !json.contains("%40"), "{json}");
}

#[test]
fn patch_inserts_html_and_css() {
    let dir = tempfile::tempdir().unwrap();
    let rec = write_rec(dir.path(), "a.dcast", &["Milk"]);
    let (css, spec, out) = (dir.path().join("mock.css"), dir.path().join("spec.json"), dir.path().join("out.dcast"));
    std::fs::write(&css, ".new { color: red } /* </style> */").unwrap();
    std::fs::write(&spec, r#"{"ops": [{"op": "insert", "selector": "ul", "position": "after", "html": "<hr>"}]}"#).unwrap();
    let (rec, css, spec, out) = (rec.to_str().unwrap(), css.to_str().unwrap(), spec.to_str().unwrap(), out.to_str().unwrap());

    // The selector and the HTML may hold `=` and `@` themselves.
    let (code, v) = run(&["patch", rec, "-o", out, "--spec", spec, "--insert", "ul[id=list]@append=<li class=new>a@b=c", "--add-css", css]);
    assert_eq!((code, v["report"]["op_matches"].clone()), (0, json!([1, 1, 1])), "{v}");
    let dom = domcast_format::reconstruct_at(&DcastArchive::read_file(out).unwrap().doc, 0).unwrap();
    assert_eq!(
        dom.to_html(dom.root_id, 99),
        "<!DOCTYPE html><html><head><style>.new { color: red } /* &lt;\\/style&gt; */</style></head>\
         <body><ul id=\"list\"><li>Milk</li><li class=\"new\">a@b=c</li></ul><hr></body></html>"
    );

    for (args, exit, error) in [
        (["--insert", "ul=<li>"], 2, "INVALID_INSERT"),
        (["--insert", "ul@append=<img src=a.png>"], 2, "INVALID_PATCH"),
        (["--add-css", "missing.css"], 3, "CSS_NOT_FOUND"),
    ] {
        let (code, v) = run(&["patch", rec, "-o", out, "--force", args[0], args[1]]);
        assert_eq!((code, v["error"]["code"].clone()), (exit, json!(error)), "{v}");
    }
}
