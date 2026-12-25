use domcast_format::{
    ColorScheme, DcastArchive, DcastDocument, DcastEvent, DcastMeta, DomNode, EventPayload,
    FLAG_SANITIZED, FrameSnapshot, InputState, KfEvent, LogEvent, LogLevel, MutEvent, NetEvent,
    PageEntry, PtrEvent, PtrKind, StyleSheetRecord, Viewport,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

fn domcast_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_domcast"))
}

fn run(args: &[&str]) -> Output {
    domcast_bin().args(args).output().expect("spawn domcast")
}

fn make_sample_archive(with_pii: bool) -> DcastArchive {
    let mut email_div = BTreeMap::new();
    email_div.insert("class".into(), "user-email".into());

    let mut secret_div = BTreeMap::new();
    secret_div.insert("class".into(), "api-key".into());

    let mut card_div = BTreeMap::new();
    card_div.insert("class".into(), "plan-card".into());
    card_div.insert("id".into(), "pro".into());

    let mut banner_div = BTreeMap::new();
    banner_div.insert("class".into(), "cookie-banner".into());

    let email_text = if with_pii {
        "alice@secretcorp.com"
    } else {
        "alex@demo.local"
    };
    let secret_text = if with_pii {
        "sk-1234567890abcdefghijklmnop"
    } else {
        "demo-token"
    };

    let tree = DomNode::Element {
        id: 0,
        tag: "#doc".into(),
        attrs: BTreeMap::new(),
        children: vec![DomNode::Element {
            id: 1,
            tag: "html".into(),
            attrs: BTreeMap::new(),
            children: vec![
                DomNode::Element {
                    id: 2,
                    tag: "head".into(),
                    attrs: BTreeMap::new(),
                    children: vec![],
                    ns: None,
                },
                DomNode::Element {
                    id: 3,
                    tag: "body".into(),
                    attrs: BTreeMap::new(),
                    children: vec![
                        DomNode::Element {
                            id: 4,
                            tag: "h1".into(),
                            attrs: {
                                let mut m = BTreeMap::new();
                                m.insert("id".into(), "heading".into());
                                m
                            },
                            children: vec![DomNode::text(5, "Dashboard")],
                            ns: None,
                        },
                        DomNode::Element {
                            id: 6,
                            tag: "div".into(),
                            attrs: email_div,
                            children: vec![DomNode::text(7, email_text)],
                            ns: None,
                        },
                        DomNode::Element {
                            id: 8,
                            tag: "div".into(),
                            attrs: secret_div,
                            children: vec![DomNode::text(9, secret_text)],
                            ns: None,
                        },
                        DomNode::Element {
                            id: 10,
                            tag: "div".into(),
                            attrs: card_div,
                            children: vec![DomNode::Element {
                                id: 11,
                                tag: "button".into(),
                                attrs: {
                                    let mut m = BTreeMap::new();
                                    m.insert("id".into(), "upgrade".into());
                                    m
                                },
                                children: vec![DomNode::text(12, "Upgrade")],
                                ns: None,
                            }],
                            ns: None,
                        },
                        DomNode::Element {
                            id: 13,
                            tag: "div".into(),
                            attrs: banner_div,
                            children: vec![DomNode::text(14, "Accept cookies")],
                            ns: None,
                        },
                    ],
                    ns: None,
                },
            ],
            ns: None,
        }],
        ns: None,
    };

    let frame = FrameSnapshot {
        sizes: Vec::new(),
        anims: Vec::new(),
        trans: Vec::new(),
        vstyle: Vec::new(),
        fonts: None,
        webfonts: Vec::new(),
        url: "http://example.local/dashboard".into(),
        title: "Dashboard".into(),
        vp: Viewport {
            w: 1280,
            h: 800,
            dpr: 1.0,
            extra: Default::default(),
        },
        color_scheme: Some(ColorScheme::Light),
        scroll: [0.0, 0.0],
        sheets: vec![StyleSheetRecord {
            id: 1,
            css: "body { font-family: system-ui; margin: 0; } .dc-blur { filter: blur(8px); }".into(),
            media: None,
            disabled: None,
            adopted: None,
            extra: Default::default(),
        }],
        adopted_sheets: vec![],
        tree,
        inputs: vec![InputState {
            id: 20,
            val: Some("initial".into()),
            chk: None,
            sel: None,
            extra: Default::default(),
        }],
        top_layer: vec![],
        scrollbar: None,
        scrollbars: None,
        opaque: Vec::new(),
        extra: Default::default(),
    };

    let mut archive = DcastArchive::new(DcastDocument {
        v: 1,
        meta: DcastMeta {
            created_at: "2026-12-21T00:00:00Z".into(),
            generator: "domcast/1.0.0".into(),
            title: "Dashboard".into(),
            url: "http://example.local/dashboard".into(),
            viewport: Viewport {
                w: 1280,
                h: 800,
                dpr: 1.0,
                extra: Default::default(),
            },
            color_scheme: ColorScheme::Light,
            duration_ms: 6000,
            pages: vec![PageEntry {
                t: 0,
                url: "http://example.local/dashboard".into(),
                title: "Dashboard".into(),
                epoch: 0,
                extra: Default::default(),
            }],
            markers: vec![],
            extra: Default::default(),
        },
        assets: BTreeMap::new(),
        audio: vec![],
        annotations: vec![],
        events: vec![
            DcastEvent::new(0, EventPayload::Kf(KfEvent { epoch: 0, frame, extra: Default::default() })),
            DcastEvent::new(
                1000,
                EventPayload::Mut(MutEvent {
                    epoch: 0,
                    txt: vec![(5, "Billing".into())],
                    ..Default::default()
                }),
            ),
            DcastEvent::new(
                1500,
                EventPayload::Ptr(PtrEvent {
                    epoch: 0,
                    k: PtrKind::Click,
                    x: 120.0,
                    y: 220.0,
                    id: Some(11),
                    sel: Some("#upgrade".into()),
                    label: Some("Upgrade".into()),
                    hover: None,
                    focus: None,
                    tx: None,
                    ty: None,
                    loc: None,
                    fv: None,
                    extra: Default::default(),
                }),
            ),
            DcastEvent::new(
                2000,
                EventPayload::Log(LogEvent {
                    lvl: LogLevel::Error,
                    text: "Sample error log".into(),
                    extra: Default::default(),
                }),
            ),
            DcastEvent::new(
                2500,
                EventPayload::Net(NetEvent {
                    method: "POST".into(),
                    url: "http://example.local/api/upgrade".into(),
                    status: 500,
                    dur_ms: 85,
                    req_bytes: Some(42),
                    res_bytes: Some(18),
                    req_body: None,
                    res_body: None,
                    extra: Default::default(),
                }),
            ),
            DcastEvent::new(
                6000,
                EventPayload::Mut(MutEvent {
                    epoch: 0,
                    txt: vec![(5, "Done".into())],
                    ..Default::default()
                }),
            ),
        ],
        extra: Default::default(),
    });
    archive.add_asset(
        b"<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'></svg>".to_vec(),
        "image/svg+xml",
        Some("http://example.local/icon.svg".into()),
    );
    archive.sanitize();
    archive.flags |= FLAG_SANITIZED;
    archive.rebuild_asset_offsets().unwrap();
    archive
}

fn write_sample(path: &Path, with_pii: bool) {
    let arch = make_sample_archive(with_pii);
    arch.write_file(path).unwrap();
}

#[test]
fn exit_codes_and_json_errors() {
    let tmp = TempDir::new().unwrap();
    let sample = tmp.path().join("sample.dcast");
    let missing = tmp.path().join("nope.dcast");
    write_sample(&sample, false);

    // Exit 3: missing input file
    let out = run(&["inspect", missing.to_str().unwrap(), "--json"]);
    assert_eq!(out.status.code(), Some(3));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["code"], "FILE_NOT_FOUND");
    assert!(v["error"]["hint"].is_string());

    // Exit 2: invalid range argument
    let out = run(&["edit", sample.to_str().unwrap(), "--trim", "9s..1s", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["code"], "INVALID_RANGE");

    // Exit 2 with its own code: asset table entries that share bytes (SCHEMA.md §1).
    let bytes = std::fs::read(&sample).unwrap();
    let meta_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let mut doc: Value = serde_json::from_reader(flate2::read::GzDecoder::new(&bytes[16..16 + meta_len])).unwrap();
    for key in ["000000000000000a", "000000000000000b"] {
        doc["assets"][key] = serde_json::json!({ "off": 0, "len": 1, "mime": "image/png" });
    }
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, &serde_json::to_vec(&doc).unwrap()).unwrap();
    let meta = gz.finish().unwrap();
    let overlap = tmp.path().join("overlap.dcast");
    std::fs::write(&overlap, [&bytes[..8], &(meta.len() as u32).to_le_bytes(), &bytes[12..16], &meta, &bytes[16 + meta_len..]].concat()).unwrap();
    let out = run(&["verify", overlap.to_str().unwrap(), "--json"]);
    assert_eq!(out.status.code(), Some(2));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"]["code"], "ASSET_RANGE_OVERLAP", "{v}");

    // Exit 4: output already exists without --force
    let out = run(&[
        "opt",
        sample.to_str().unwrap(),
        "-o",
        sample.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(4));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["code"], "OUTPUT_EXISTS");

    // Exit 5: browser/CDP failure
    let out = run(&[
        "rec",
        "-o",
        tmp.path().join("bad.dcast").to_str().unwrap(),
        "--cdp",
        "1",
        "--duration",
        "100ms",
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(5));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["retryable"], true);
}

#[test]
fn opt_patch_pii_gate_edit_concat_inspect_export_verify_skill() {
    let tmp = TempDir::new().unwrap();
    let raw = tmp.path().join("raw.dcast");
    let opt_out = tmp.path().join("opt.dcast");
    let clean = tmp.path().join("clean.dcast");
    let edited = tmp.path().join("edited.dcast");
    let merged = tmp.path().join("merged.dcast");
    let html_out = tmp.path().join("demo.html");
    let skill_dir = tmp.path().join("skill");
    write_sample(&raw, true);

    // 1. patch --verify-no-pii MUST fail with exit code 6 on raw PII archive
    let out = run(&[
        "patch",
        raw.to_str().unwrap(),
        "-o",
        clean.to_str().unwrap(),
        "--verify-no-pii",
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(6));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"]["code"], "PII_DETECTED");

    // 2. patch redacting email, API key, removing cookie banner, setting text & attr -> exits 0
    let out = run(&[
        "patch",
        raw.to_str().unwrap(),
        "-o",
        clean.to_str().unwrap(),
        "--redact",
        ".user-email",
        "--redact-regex",
        "sk-[A-Za-z0-9]{16,}",
        "--remove",
        ".cookie-banner",
        "--set-text",
        "#heading=Acme Console",
        "--set-attr",
        "#pro@data-featured=true",
        "--verify-no-pii",
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], true);
    assert!(v["report"]["total_matches"].as_u64().unwrap() >= 4);

    // 3. opt with --strip-provenance
    let out = run(&[
        "opt",
        clean.to_str().unwrap(),
        "-o",
        opt_out.to_str().unwrap(),
        "--strip-provenance",
        "--no-fonts",
        "--no-webp",
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0));
    let opt_arch = DcastArchive::read_file(&opt_out).unwrap();
    assert!(opt_arch.doc.assets.values().all(|a| a.orig_url.is_none()));

    // 4. edit (--trim, --compress-idle, --speed)
    let out = run(&[
        "edit",
        clean.to_str().unwrap(),
        "-o",
        edited.to_str().unwrap(),
        "--trim",
        "0s..5s",
        "--speed",
        "2x",
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0));
    let edited_arch = DcastArchive::read_file(&edited).unwrap();
    assert!(edited_arch.doc.computed_duration_ms() <= 3000);

    // 5. concat
    let out = run(&[
        "concat",
        clean.to_str().unwrap(),
        edited.to_str().unwrap(),
        "-o",
        merged.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0));
    let merged_arch = DcastArchive::read_file(&merged).unwrap();
    assert!(merged_arch.doc.computed_duration_ms() > 6000);

    // 6. inspect (all modes)
    let out = run(&["inspect", clean.to_str().unwrap(), "--fields", "meta,clicks,errors", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["clicks"].as_array().unwrap().len(), 1);
    assert_eq!(v["console_errors"].as_array().unwrap().len(), 1);

    let out = run(&["inspect", clean.to_str().unwrap(), "--at", "1.5s", "--selector", "#heading"]);
    assert_eq!(out.status.code(), Some(0));
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(s.contains("Acme Console"));

    let out = run(&["inspect", clean.to_str().unwrap(), "--diff", "0s..1.5s", "--json"]);
    assert_eq!(out.status.code(), Some(0));

    let out = run(&["inspect", clean.to_str().unwrap(), "--search", "Acme Console", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    let hits: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(!hits.as_array().unwrap().is_empty());

    let out = run(&["inspect", clean.to_str().unwrap(), "--console", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap().as_array().unwrap().len(), 1);

    let out = run(&["inspect", clean.to_str().unwrap(), "--network", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap().as_array().unwrap().len(), 1);

    let out = run(&["inspect", clean.to_str().unwrap(), "--to-playwright"]);
    assert_eq!(out.status.code(), Some(0));
    let pw = String::from_utf8_lossy(&out.stdout);
    assert!(pw.contains("@playwright/test"));
    assert!(pw.contains("#upgrade"));

    // 7. export .html standalone zero-network bundle
    let out = run(&[
        "export",
        clean.to_str().unwrap(),
        "-o",
        html_out.to_str().unwrap(),
        "--copy-mode",
        "--title",
        "Demo Recording",
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0));
    let html = std::fs::read_to_string(&html_out).unwrap();
    assert!(html.contains("<domcast-player"));
    assert!(html.contains("copy-mode"));
    assert!(html.contains("Demo Recording"));
    assert!(html.contains("createPlayer"));
    assert!(html.contains("atob("));

    // 8. verify passes on clean sanitized file
    let out = run(&["verify", clean.to_str().unwrap(), "--json"]);
    assert_eq!(out.status.code(), Some(0));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], true);

    // 9. verify fails with exit 6 on unsanitized archive
    let bad = tmp.path().join("unsanitized.dcast");
    let mut bad_arch = make_sample_archive(false);
    bad_arch.flags &= !FLAG_SANITIZED;
    bad_arch.write_file(&bad).unwrap();
    let out = run(&["verify", bad.to_str().unwrap(), "--json"]);
    assert_eq!(out.status.code(), Some(6));
    // Exactly one JSON document: the result and the error together.
    let stdout = String::from_utf8_lossy(&out.stdout);
    let docs: Vec<serde_json::Value> = serde_json::Deserializer::from_str(&stdout)
        .into_iter::<serde_json::Value>()
        .collect::<Result<_, _>>()
        .expect("stdout is JSON");
    assert_eq!(docs.len(), 1, "{stdout}");
    assert_eq!(docs[0]["ok"], false);
    assert_eq!(docs[0]["error"]["code"], "VERIFY_FAILED");
    assert_eq!(docs[0]["sanitized"], false, "the verify result is in the same document");

    // 10. skill show & skill install --dir
    let out = run(&["skill", "show"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("name: domcast"));

    let out = run(&["skill", "install", "--dir", skill_dir.to_str().unwrap(), "--json"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(skill_dir.join("SKILL.md").is_file());
    for name in ["record.md", "read.md", "change.md", "export-and-play.md"] {
        assert!(skill_dir.join("references").join(name).is_file(), "{name}");
    }
}

#[tokio::test]
async fn live_cli_rec_opt_verify_export_and_session_triad() {
    if domcast_cdp::find_chrome_binary().is_err() {
        eprintln!("skipping live CLI E2E test: Chrome binary not found");
        return;
    }

    let tmp = TempDir::new().unwrap();
    let mut routes = std::collections::HashMap::new();
    let page = br#"<!doctype html><html><head><meta charset="utf-8"><title>CLI Live E2E</title>
<style>body{font-family:system-ui;background:#111;color:#fff;padding:24px}</style></head>
<body><h1 id="h">CLI Live Test</h1><img src="/dot.svg" width="32" height="32"></body></html>"#
        .to_vec();
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><circle cx="16" cy="16" r="14" fill="#10b981"/></svg>"##
        .to_vec();
    routes.insert("/".into(), ("text/html; charset=utf-8".into(), page));
    routes.insert("/dot.svg".into(), ("image/svg+xml".into(), svg));
    let server = domcast_cdp::EphemeralServer::start(routes).await.unwrap();
    let url = format!("{}/", server.base_url);

    let raw = tmp.path().join("raw.dcast");
    let opt = tmp.path().join("opt.dcast");
    let html = tmp.path().join("out.html");
    let mp4 = tmp.path().join("out.mp4");
    let sess_out = tmp.path().join("session.dcast");
    let bin = env!("CARGO_BIN_EXE_domcast");

    // 1. rec -> opt -> verify --browser -> export .html -> export .mp4
    let out = tokio::process::Command::new(bin)
        .args(["rec", &url, "-o", raw.to_str().unwrap(), "--duration", "800ms", "--viewport", "640x480", "--json"])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "rec stderr: {}", String::from_utf8_lossy(&out.stderr));

    let out = tokio::process::Command::new(bin)
        .args(["opt", raw.to_str().unwrap(), "-o", opt.to_str().unwrap(), "--json"])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "opt stderr: {}", String::from_utf8_lossy(&out.stderr));

    let out = tokio::process::Command::new(bin)
        .args(["verify", opt.to_str().unwrap(), "--browser", "--json"])
        .output()
        .await
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "verify stdout: {} stderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let out = tokio::process::Command::new(bin)
        .args(["export", opt.to_str().unwrap(), "-o", html.to_str().unwrap(), "--json"])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(html.is_file());

    let has_ffmpeg = Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if has_ffmpeg {
        let out = tokio::process::Command::new(bin)
            .args([
                "export",
                opt.to_str().unwrap(),
                "-o",
                mp4.to_str().unwrap(),
                "--fps",
                "8",
                "--size",
                "640x480",
                "--json",
            ])
            .output()
            .await
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "mp4 stderr: {}", String::from_utf8_lossy(&out.stderr));
        let mp4_bytes = std::fs::read(&mp4).unwrap();
        assert!(mp4_bytes.len() > 1000);
        assert_eq!(&mp4_bytes[4..8], b"ftyp");
    }

    // 2. Non-blocking agent session triad: start -> mark -> stop
    let sid = format!("e2e-{}", std::process::id());
    let out = tokio::process::Command::new(bin)
        .args(["start", &url, "--session", &sid, "--viewport", "640x480", "--json"])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "start stderr: {}", String::from_utf8_lossy(&out.stderr));

    let out = tokio::process::Command::new(bin)
        .args(["mark", "step-one", "--label", "First step", "--selector", "#h", "--session", &sid, "--json"])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "mark stderr: {}", String::from_utf8_lossy(&out.stderr));

    let out = tokio::process::Command::new(bin)
        .args(["stop", "--session", &sid, "-o", sess_out.to_str().unwrap(), "--opt", "--verify", "--json"])
        .output()
        .await
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stop stdout: {} stderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let sess_arch = DcastArchive::read_file(&sess_out).unwrap();
    assert!(!sess_arch.doc.meta.markers.is_empty(), "expected marker in session archive");

    server.shutdown();
}

/// A browser the test owns (like Playwright/BrowserOS would), exposing CDP on a real port.
struct ExternalChrome {
    child: std::process::Child,
    port: u16,
    _profile: TempDir,
}

impl ExternalChrome {
    fn launch(urls: &[String]) -> Self {
        let profile = TempDir::new().unwrap();
        let log = profile.path().join("chrome.log");
        let mut cmd = Command::new(domcast_cdp::find_chrome_binary().unwrap());
        // Port 0: Chrome picks a free port and says which (a port picked here could be taken by
        // a parallel test before Chrome binds it).
        cmd.arg("--headless=new")
            .arg("--mute-audio")
            .arg("--remote-debugging-port=0")
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .args(urls)
            .stdout(std::process::Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap());
        if std::env::var("CHROME_NO_SANDBOX").is_ok_and(|v| v == "1") {
            cmd.arg("--no-sandbox");
        }
        let mut child = cmd.spawn().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let port = loop {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            if let Some(port) = text
                .lines()
                .find_map(|l| l.split("DevTools listening on ws://127.0.0.1:").nth(1))
                .and_then(|rest| rest.split('/').next())
                .and_then(|p| p.parse::<u16>().ok())
            {
                break port;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Chrome did not report its DevTools port (exit: {:?}): {text}",
                child.try_wait()
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        Self {
            child,
            port,
            _profile: profile,
        }
    }

    async fn pages(&self) -> Vec<domcast_cdp::TargetInfo> {
        domcast_cdp::fetch_json_list(&format!("http://127.0.0.1:{}", self.port))
            .await
            .unwrap()
            .into_iter()
            .filter(|t| t.target_type == "page")
            .collect()
    }
}

impl Drop for ExternalChrome {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test]
async fn live_cli_rec_and_session_attach_to_existing_browser_via_cdp() {
    if domcast_cdp::find_chrome_binary().is_err() {
        eprintln!("skipping --cdp attach test: Chrome binary not found");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let mut routes = std::collections::HashMap::new();
    routes.insert(
        "/attach-me".into(),
        (
            "text/html; charset=utf-8".into(),
            br#"<!doctype html><html><head><title>Attach Target</title></head><body><h1 id="h">Attached Page</h1><p id="p">before</p></body></html>"#.to_vec(),
        ),
    );
    routes.insert(
        "/other".into(),
        (
            "text/html; charset=utf-8".into(),
            br#"<!doctype html><html><head><title>Other</title></head><body><h1>Other tab</h1></body></html>"#.to_vec(),
        ),
    );
    let server = domcast_cdp::EphemeralServer::start(routes).await.unwrap();
    let mut chrome = ExternalChrome::launch(&[format!("{}/other", server.base_url)]);
    // Second tab opened the way a user/automation would (headless takes one startup URL).
    let version = domcast_cdp::fetch_json_version(&format!("http://127.0.0.1:{}", chrome.port))
        .await
        .unwrap();
    let browser = domcast_cdp::CdpClient::connect(&version.web_socket_debugger_url.unwrap())
        .await
        .unwrap();
    browser
        .call(
            "Target.createTarget",
            serde_json::json!({ "url": format!("{}/attach-me", server.base_url) }),
        )
        .await
        .unwrap();
    // Wait for both tabs to commit.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while chrome.pages().await.iter().filter(|t| t.url.starts_with("http")).count() < 2 {
        assert!(std::time::Instant::now() < deadline, "tabs never loaded");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let before = chrome.pages().await;
    let target = before.iter().find(|t| t.url.ends_with("/attach-me")).unwrap().clone();

    // The "user" keeps working in the tab while domcast records it.
    let user = domcast_cdp::CdpClient::connect(target.web_socket_debugger_url.as_deref().unwrap())
        .await
        .unwrap();
    let bin = env!("CARGO_BIN_EXE_domcast");
    let out_path = tmp.path().join("attached.dcast");
    let port = chrome.port.to_string();
    let rec = tokio::process::Command::new(bin)
        .args(["rec", "--cdp", &port, "--target", "attach-me", "-o", out_path.to_str().unwrap(), "--duration", "1500ms", "--json"])
        .output();
    let edit = async {
        tokio::time::sleep(std::time::Duration::from_millis(900)).await;
        user.eval_json(None, "document.getElementById('p').textContent = 'changed while attached'", false, std::time::Duration::from_secs(5))
            .await
            .unwrap();
    };
    let (out, _) = tokio::join!(rec, edit);
    let out = out.unwrap();
    assert_eq!(out.status.code(), Some(0), "rec --cdp stderr: {}", String::from_utf8_lossy(&out.stderr));

    // Same browser, same tabs: nothing opened, nothing closed.
    assert!(chrome.child.try_wait().unwrap().is_none(), "external browser must stay alive");
    let after = chrome.pages().await;
    assert_eq!(after.len(), before.len(), "no tab opened or closed: {after:?}");
    assert!(after.iter().any(|t| t.id == target.id), "recorded tab still open");

    let archive = DcastArchive::read_file(&out_path).unwrap();
    assert_eq!(archive.doc.meta.title, "Attach Target");
    let end = domcast_format::reconstruct_at(&archive.doc, archive.doc.meta.duration_ms).unwrap();
    let html = end.to_html(end.root_id, 32);
    assert!(html.contains("changed while attached"), "live edit recorded: {html}");
    assert!(!html.contains("Other tab"));
    assert!(domcast_format::verify_invariants(&archive).is_empty());

    // Agent session triad against the same tab (by target id).
    let sid = format!("attach-{}", std::process::id());
    let sess_out = tmp.path().join("attached-session.dcast");
    let out = tokio::process::Command::new(bin)
        .args(["start", "--cdp", &port, "--target", &target.id, "--session", &sid, "--json"])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "start --cdp stderr: {}", String::from_utf8_lossy(&out.stderr));
    let out = tokio::process::Command::new(bin)
        .args(["mark", "attached", "--selector", "#h", "--session", &sid, "--json"])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let out = tokio::process::Command::new(bin)
        .args(["stop", "--session", &sid, "-o", sess_out.to_str().unwrap(), "--json"])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "stop stderr: {}", String::from_utf8_lossy(&out.stderr));
    let sess = DcastArchive::read_file(&sess_out).unwrap();
    assert!(sess.doc.meta.markers.iter().any(|m| m.name == "attached" && m.target_id.is_some()));
    assert!(chrome.child.try_wait().unwrap().is_none(), "browser alive after stop");
    assert_eq!(chrome.pages().await.len(), before.len());

    // Unknown target: exit 3 (not found) with the open pages listed.
    let out = tokio::process::Command::new(bin)
        .args(["rec", "--cdp", &port, "--target", "no-such-tab", "-o", tmp.path().join("x.dcast").to_str().unwrap(), "--duration", "200ms", "--json"])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let err: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(err["error"]["code"], "TARGET_NOT_FOUND");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(msg.contains("no-such-tab") && msg.contains("attach-me"), "{msg}");

    server.shutdown();
}

#[test]
fn mcp_stdio_initialize_list_and_call_match_cli_json() {
    use std::io::{BufRead, BufReader, Write};
    let tmp = TempDir::new().unwrap();
    let file = tmp.path().join("mcp.dcast");
    write_sample(&file, false);

    let mut child = domcast_bin()
        .arg("mcp")
        .env("DOMCAST_MCP_ROOT", tmp.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut rpc = |msg: Value| -> Option<Value> {
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        msg.get("id")?;
        Some(serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap())
    };

    let init = rpc(serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } } }))
    .unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "domcast");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert!(rpc(serde_json::json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).is_none());

    let list = rpc(serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).unwrap();
    let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["record_start", "record_mark", "record_stop", "inspect", "diff", "annotate", "search", "patch", "export"]);

    // A tool result is exactly the CLI's --json output.
    let call = rpc(serde_json::json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
        "name": "inspect", "arguments": { "file": file.to_str().unwrap() } } }))
    .unwrap();
    assert_eq!(call["result"]["isError"], false);
    let via_mcp: Value = serde_json::from_str(call["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let via_cli: Value = serde_json::from_slice(&run(&["inspect", file.to_str().unwrap(), "--json"]).stdout).unwrap();
    assert_eq!(via_mcp, via_cli);
    assert_eq!(call["result"]["structuredContent"], via_cli);

    let search = rpc(serde_json::json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
        "name": "search", "arguments": { "file": file.to_str().unwrap(), "query": "plan" } } }))
    .unwrap();
    assert_eq!(search["result"]["isError"], false, "{search}");

    // Errors keep the self-correcting envelope and are flagged isError.
    let missing = rpc(serde_json::json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {
        "name": "inspect", "arguments": { "file": tmp.path().join("nope.dcast").to_str().unwrap() } } }))
    .unwrap();
    assert_eq!(missing["result"]["isError"], true);
    assert_eq!(missing["result"]["structuredContent"]["ok"], false);
    assert!(missing["result"]["structuredContent"]["error"]["hint"].is_string());

    // Arguments are data and paths stay in the workspace (M16).
    for args in [
        serde_json::json!({ "file": "--help" }),
        serde_json::json!({ "file": "/etc/hosts" }),
        serde_json::json!({ "file": "../outside.dcast" }),
    ] {
        let r = rpc(serde_json::json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": { "name": "inspect", "arguments": args } }))
            .unwrap();
        assert_eq!(r["result"]["isError"], true, "{r}");
        assert_eq!(r["result"]["structuredContent"]["error"]["code"], "BAD_TOOL_ARGUMENTS", "{r}");
    }

    let unknown = rpc(serde_json::json!({ "jsonrpc": "2.0", "id": 6, "method": "nope" })).unwrap();
    assert_eq!(unknown["error"]["code"], -32601);

    drop(stdin);
    assert!(child.wait().unwrap().success());
}

/// domcast records a tab while an agent tool (Playwright over CDP) drives the same tab.
#[tokio::test]
async fn live_rec_coexists_with_playwright_on_the_same_tab() {
    if domcast_cdp::find_chrome_binary().is_err() {
        eprintln!("skipping coexistence test: Chrome binary not found");
        return;
    }
    let pw_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/playwright");
    let has_playwright = Command::new("node")
        .current_dir(&pw_dir)
        .args(["-e", "require.resolve('playwright')"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !has_playwright {
        eprintln!("skipping coexistence test: playwright not installed (pnpm install)");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let mut routes = std::collections::HashMap::new();
    routes.insert(
        "/flow".into(),
        (
            "text/html; charset=utf-8".into(),
            br#"<!doctype html><html><head><title>Agent Flow</title></head><body>
<h1>Checkout</h1><input id="name" placeholder="Your name"><button id="go">Continue</button><p id="status">idle</p>
<script>document.getElementById('go').addEventListener('click',()=>{document.getElementById('status').textContent='Clicked!';});</script>
</body></html>"#
                .to_vec(),
        ),
    );
    routes.insert(
        "/done".into(),
        (
            "text/html; charset=utf-8".into(),
            br#"<!doctype html><html><head><title>Done</title></head><body><h1 id="done">Order placed</h1></body></html>"#.to_vec(),
        ),
    );
    let server = domcast_cdp::EphemeralServer::start(routes).await.unwrap();
    let chrome = ExternalChrome::launch(&[format!("{}/flow", server.base_url)]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !chrome.pages().await.iter().any(|t| t.url.ends_with("/flow")) {
        assert!(std::time::Instant::now() < deadline, "flow page never loaded");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    let bin = env!("CARGO_BIN_EXE_domcast");
    let out_path = tmp.path().join("agent.dcast");
    let port = chrome.port.to_string();
    let mut rec_child = tokio::process::Command::new(bin)
        .args(["rec", "--cdp", &port, "--target", "/flow", "-o", out_path.to_str().unwrap(), "--duration", "8s", "--json"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Wait for the recorder's own signal (first keyframe captured), not for a time.
    let mut rec_err = tokio::io::BufReader::new(rec_child.stderr.take().unwrap());
    let mut stderr_text = String::new();
    loop {
        use tokio::io::AsyncBufReadExt;
        let mut line = String::new();
        let n = tokio::time::timeout(std::time::Duration::from_secs(60), rec_err.read_line(&mut line))
            .await
            .expect("recorder never reported it was recording")
            .unwrap();
        assert!(n > 0, "recorder exited before recording: {stderr_text}");
        stderr_text.push_str(&line);
        if line.trim() == "domcast: recording" {
            break;
        }
    }
    let agent_js = format!(
        r#"const {{ chromium }} = require('playwright');
(async () => {{
  const browser = await chromium.connectOverCDP('http://127.0.0.1:{port}');
  const page = browser.contexts()[0].pages().find(p => p.url().endsWith('/flow'));
  await page.click('#go');
  await page.fill('#name', 'hello agent');
  const status = await page.textContent('#status');
  const typed = await page.inputValue('#name');
  await page.waitForTimeout(800);
  await page.goto('{base}/done');
  const done = await page.textContent('#done');
  console.log(JSON.stringify({{ status, typed, done }}));
  process.exit(0);
}})().catch(e => {{ console.error(e); process.exit(1); }});"#,
        base = server.base_url
    );
    let agent_out = tokio::process::Command::new("node")
        .current_dir(&pw_dir)
        .args(["-e", &agent_js])
        .output()
        .await
        .unwrap();
    let rec_out = rec_child.wait_with_output().await.unwrap();

    // The agent's actions were unaffected.
    assert!(agent_out.status.success(), "agent failed: {}", String::from_utf8_lossy(&agent_out.stderr));
    let agent: Value = serde_json::from_slice(&agent_out.stdout).unwrap();
    assert_eq!(agent["status"], "Clicked!");
    assert_eq!(agent["typed"], "hello agent");
    assert_eq!(agent["done"], "Order placed");

    // The recording followed the agent across both pages. The "Clicked!" state lasted 800 ms,
    // longer than the recorder's lag bound: it is recorded, unless the recorder could not keep
    // its bound under load, which it must then report (late reads: exit 6, not faithful).
    let report: Value = serde_json::from_slice(&rec_out.stdout).unwrap();
    if report["capture"]["late_reads"].as_u64().unwrap_or(0) > 0 {
        assert_eq!(rec_out.status.code(), Some(6), "late reads must fail rec: {report}");
        assert_eq!(report["error"]["code"], "CAPTURE_NOT_FAITHFUL", "{report}");
        server.shutdown();
        return;
    }
    assert_eq!(rec_out.status.code(), Some(0), "rec: {report}");
    assert_eq!(report["self_check"]["ok"], true, "{report}");
    let archive = DcastArchive::read_file(&out_path).unwrap();
    let urls: Vec<&str> = archive.doc.meta.pages.iter().map(|p| p.url.as_str()).collect();
    assert!(urls.iter().any(|u| u.ends_with("/flow")) && urls.iter().any(|u| u.ends_with("/done")), "pages: {urls:?}");
    let first_page_end = archive.doc.meta.pages.iter().find(|p| p.url.ends_with("/done")).unwrap().t.saturating_sub(1);
    let before_nav = domcast_format::reconstruct_at(&archive.doc, first_page_end).unwrap();
    // The typed value is state before the navigation (from a keyframe or an `inp`, whichever
    // the timing produced).
    assert!(
        before_nav.inputs.values().any(|i| i.val.as_deref() == Some("hello agent")),
        "typed value recorded: {:?}",
        before_nav.inputs
    );
    assert!(
        before_nav.to_html(before_nav.root_id, 16).contains("Clicked!"),
        "timeline: {:?} report: {report}",
        archive.doc.events.iter().map(|e| (e.t, e.payload.code())).collect::<Vec<_>>()
    );
    let end = domcast_format::reconstruct_at(&archive.doc, archive.doc.meta.duration_ms).unwrap();
    assert!(end.to_html(end.root_id, 16).contains("Order placed"));
    let verify = run(&["verify", out_path.to_str().unwrap(), "--json"]);
    assert_eq!(verify.status.code(), Some(0), "verify: {}", String::from_utf8_lossy(&verify.stdout));
    server.shutdown();
}

/// A page that fails to load is a failure, not a recording of Chrome's error page: `rec`
/// exits 5 with one JSON error and writes nothing; with `--allow-error-pages` it records the
/// error page on purpose, and `verify` flags it.
#[test]
fn rec_of_an_unreachable_url_fails_unless_error_pages_are_allowed() {
    if domcast_cdp::find_chrome_binary().is_err() {
        return;
    }
    let tmp = TempDir::new().unwrap();
    let out_path = tmp.path().join("unreachable.dcast");
    let out = run(&["rec", "http://127.0.0.1:1/", "--duration", "2s", "-o", out_path.to_str().unwrap(), "--json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(5), "{stdout}");
    let docs: Vec<Value> = serde_json::Deserializer::from_str(&stdout).into_iter::<Value>().collect::<Result<_, _>>().unwrap();
    assert_eq!(docs.len(), 1, "{stdout}");
    assert_eq!(docs[0]["error"]["code"], "NAVIGATION_FAILED", "{stdout}");
    assert!(docs[0]["error"]["message"].as_str().unwrap().contains("127.0.0.1:1"));
    assert!(!out_path.exists(), "no file for a failed navigation");

    let out = run(&[
        "rec", "http://127.0.0.1:1/", "--duration", "2s", "-o", out_path.to_str().unwrap(), "--json", "--allow-error-pages",
    ]);
    assert!(out_path.exists(), "recorded on purpose: {}", String::from_utf8_lossy(&out.stdout));
    let out = run(&["verify", out_path.to_str().unwrap(), "--json"]);
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(6));
    assert!(v["violations"].as_array().unwrap().iter().any(|x| x["code"] == "ERROR_PAGE"), "{v}");
}

/// `inspect --at --boxes` shows boxes in text and JSON: geometry comes from laying the replay
/// out at that time in Chrome (a recording stores none).
#[test]
fn inspect_at_boxes_shows_boxes_in_text_and_json() {
    if domcast_cdp::find_chrome_binary().is_err() {
        return;
    }
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("sample.dcast");
    write_sample(&path, false);
    let out = run(&["inspect", path.to_str().unwrap(), "--at", "0s", "--boxes"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains(" box="), "{text}");
    let out = run(&["inspect", path.to_str().unwrap(), "--at", "0s", "--boxes", "--styles", "--json"]);
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let layout = v["layout"].as_object().expect("layout");
    assert!(!layout.is_empty());
    assert!(layout.values().any(|l| l["w"].as_f64().unwrap_or(0.0) > 0.0 && l["s"]["display"].is_string()), "{v}");
}

/// One `mark` is one marker: start, mark x3, stop, inspect lists exactly 3 (JSON and text),
/// and the file's `meta.markers` index equals its `mark` events.
#[tokio::test]
async fn three_marks_are_three_markers() {
    if domcast_cdp::find_chrome_binary().is_err() {
        return;
    }
    let mut routes = std::collections::HashMap::new();
    routes.insert("/".to_string(), ("text/html".to_string(), b"<!doctype html><title>m</title><p>marks".to_vec()));
    let server = domcast_cdp::EphemeralServer::start(routes).await.unwrap();
    let tmp = TempDir::new().unwrap();
    let out_path = tmp.path().join("marks.dcast");
    let session = format!("marks-{}", std::process::id());
    let url = format!("{}/", server.base_url);
    let run_async = |args: Vec<String>| tokio::task::spawn_blocking(move || domcast_bin().args(&args).output().unwrap());
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let started = run_async(s(&["start", &url, "--session", &session, "--json"])).await.unwrap();
    assert_eq!(started.status.code(), Some(0), "{}", String::from_utf8_lossy(&started.stdout));
    for i in 1..=3 {
        let m = run_async(s(&["mark", &format!("step{i}"), "--session", &session, "--json"])).await.unwrap();
        assert_eq!(m.status.code(), Some(0), "{}", String::from_utf8_lossy(&m.stdout));
    }
    let stopped = run_async(s(&["stop", "--session", &session, "-o", out_path.to_str().unwrap(), "--json"])).await.unwrap();
    assert_eq!(stopped.status.code(), Some(0), "{}", String::from_utf8_lossy(&stopped.stdout));

    let json: Value = serde_json::from_slice(&run(&["inspect", out_path.to_str().unwrap(), "--json"]).stdout).unwrap();
    let names: Vec<&str> = json["markers"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["step1", "step2", "step3"]);
    let text = String::from_utf8_lossy(&run(&["inspect", out_path.to_str().unwrap()]).stdout).to_string();
    assert_eq!(text.matches(" step").count(), 3, "{text}");
    let archive = DcastArchive::read_file(&out_path).unwrap();
    assert_eq!(archive.doc.meta.markers, archive.doc.markers());
}

/// `stop` fails as `rec` does when the recording lacks a file the page shows: here a font the
/// server gives once (`no-store`), to a page loaded before the session attached.
#[tokio::test(flavor = "multi_thread")]
async fn stop_of_an_unfaithful_recording_exits_6() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if domcast_cdp::find_chrome_binary().is_err() {
        return;
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let fonts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let given = fonts.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let given = given.clone();
            tokio::spawn(async move {
                let (mut req, mut chunk) = (Vec::new(), [0u8; 4096]);
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => req.extend_from_slice(&chunk[..n]),
                    }
                }
                let (status, mime, body): (_, _, &[u8]) = if !req.starts_with(b"GET /f.woff2") {
                    ("200 OK", "text/html", b"<!doctype html><title>once</title><style>@font-face{font-family:F;src:url(/f.woff2)}p{font-family:F}</style><p>one font")
                } else if given.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    ("200 OK", "font/woff2", include_bytes!("fixtures/geist-latin.woff2"))
                } else {
                    ("410 Gone", "text/plain", b"")
                };
                let head = format!("HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(body).await;
            });
        }
    });
    let chrome = ExternalChrome::launch(&[format!("{base}/once")]);
    let page = loop {
        if let Some(p) = chrome.pages().await.into_iter().find(|p| p.url.ends_with("/once")) {
            break p;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    let cdp = domcast_cdp::CdpClient::connect(page.web_socket_debugger_url.as_ref().unwrap()).await.unwrap();
    // The tab may still show its first empty document: ask until the page's font is there.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let font = "document.readyState === 'complete' && [...document.fonts].map((f) => f.status).join()";
    while cdp.eval_json(None, font, false, std::time::Duration::from_secs(5)).await.ok() != Some(Value::from("loaded")) {
        assert!(std::time::Instant::now() < deadline, "the page never showed its font");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    cdp.close();

    let tmp = TempDir::new().unwrap();
    let out_path = tmp.path().join("once.dcast");
    let session = format!("once-{}", std::process::id());
    let port = chrome.port.to_string();
    let run_async = |args: Vec<String>| tokio::task::spawn_blocking(move || domcast_bin().args(&args).output().unwrap());
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let started = run_async(s(&["start", "--cdp", &port, "--target", &page.id, "--session", &session, "--json"])).await.unwrap();
    assert_eq!(started.status.code(), Some(0), "{}", String::from_utf8_lossy(&started.stdout));
    let stopped = run_async(s(&["stop", "--session", &session, "-o", out_path.to_str().unwrap(), "--json"])).await.unwrap();
    let v: Value = serde_json::from_slice(&stopped.stdout).unwrap();
    assert_eq!(stopped.status.code(), Some(6), "{v}");
    assert_eq!((&v["ok"], &v["error"]["code"]), (&Value::Bool(false), &Value::from("CAPTURE_NOT_FAITHFUL")), "{v}");
    assert_eq!(v["lost_assets"][0]["url"], format!("{base}/f.woff2"), "{v}");
    assert!(v["self_check"]["ok"].is_boolean() && v["capture"]["reads"].is_number(), "{v}");
    assert!(DcastArchive::read_file(&out_path).is_ok(), "saved either way");
}

/// M15: a recorder killed with SIGKILL takes its launched Chrome (and helpers) down with it.
#[cfg(unix)]
#[tokio::test]
async fn sigkill_of_rec_does_not_orphan_chrome() {
    if domcast_cdp::find_chrome_binary().is_err() {
        return;
    }
    let mut routes = std::collections::HashMap::new();
    routes.insert("/".to_string(), ("text/html".to_string(), b"<!doctype html><title>k</title><p>kill me".to_vec()));
    let server = domcast_cdp::EphemeralServer::start(routes).await.unwrap();
    let tmp = TempDir::new().unwrap();
    let marker = format!("--dc-orphan-test={}", std::process::id());
    // The pattern without its leading dashes (pgrep would take it for an option).
    let pattern = marker.trim_start_matches('-').to_string();
    let running = || Command::new("pgrep").args(["-f", &pattern]).output().map(|o| !o.stdout.is_empty()).unwrap_or(false);
    let mut rec = domcast_bin()
        .args(["rec", &format!("{}/", server.base_url), "--duration", "60s", "-o", tmp.path().join("k.dcast").to_str().unwrap()])
        .env("CHROME_ARGS", &marker)
        .stdout(std::process::Stdio::null())
        .stderr(std::fs::File::create(tmp.path().join("rec.log")).unwrap())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !running() {
        assert!(
            std::time::Instant::now() < deadline,
            "Chrome never started: {}",
            std::fs::read_to_string(tmp.path().join("rec.log")).unwrap_or_default()
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    rec.kill().unwrap(); // SIGKILL
    rec.wait().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while running() {
        assert!(std::time::Instant::now() < deadline, "Chrome outlived the killed recorder");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// Ranges are intersected with the recording [0, duration]: a trim past the end ends at the
/// end (never a duration invented from the request), and an empty intersection is exit 2.
/// Same rule for --cut, patch --range / --from/--to, inspect --diff and inspect --at.
#[test]
fn ranges_are_clamped_to_the_recording() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("r.dcast");
    write_sample(&src, false);
    let duration = DcastArchive::read_file(&src).unwrap().doc.computed_duration_ms();
    assert!(duration > 2078, "sample duration {duration}");
    let p = |n: &str| tmp.path().join(n).to_str().unwrap().to_string();
    let code = |args: &[&str]| run(args).status.code();

    // Trim past the end: the output ends where the recording ends.
    let trimmed = p("t.dcast");
    assert_eq!(code(&["edit", src.to_str().unwrap(), "-o", &trimmed, "--trim", "2.078s..999s", "--json"]), Some(0));
    let out = DcastArchive::read_file(Path::new(&trimmed)).unwrap();
    assert_eq!(out.doc.meta.duration_ms, duration - 2078, "trim is the intersection");
    // Entirely outside: exit 2, nothing written.
    let none = p("none.dcast");
    let o = run(&["edit", src.to_str().unwrap(), "-o", &none, "--trim", "999s..1000s", "--json"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stdout).contains("RANGE_OUTSIDE_RECORDING"));
    assert!(!Path::new(&none).exists());
    assert_eq!(code(&["edit", src.to_str().unwrap(), "-o", &p("c.dcast"), "--cut", "999s..1000s", "--json"]), Some(2));
    assert_eq!(code(&["edit", src.to_str().unwrap(), "-o", &p("c2.dcast"), "--cut", "1s..999s", "--json"]), Some(0));

    // patch --range / --from --to
    assert_eq!(code(&["patch", src.to_str().unwrap(), "-o", &p("p.dcast"), "--range", "999s..1000s", "--redact", "h1", "--json"]), Some(2));
    assert_eq!(code(&["patch", src.to_str().unwrap(), "-o", &p("p2.dcast"), "--range", "0s..999s", "--redact", "h1", "--json"]), Some(0));
    assert_eq!(code(&["patch", src.to_str().unwrap(), "-o", &p("p3.dcast"), "--from", "999s", "--redact", "h1", "--json"]), Some(2));

    // inspect --diff / --at
    assert_eq!(code(&["inspect", src.to_str().unwrap(), "--diff", "0s..999s", "--json"]), Some(0));
    assert_eq!(code(&["inspect", src.to_str().unwrap(), "--diff", "999s..1000s", "--json"]), Some(2));
    assert_eq!(code(&["inspect", src.to_str().unwrap(), "--at", "999s", "--json"]), Some(2));
}

/// m2: `--rolling` never did anything (no engine code read it); it is gone, not silently ignored.
#[test]
fn rolling_is_not_an_option() {
    for cmd in ["rec", "start"] {
        let out = run(&[cmd, "--rolling", "30s", "--json"]);
        assert_eq!(out.status.code(), Some(2), "{cmd}: {}", String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stderr).contains("--rolling"));
    }
}

#[test]
fn export_controls_and_search_can_be_turned_off() {
    let tmp = TempDir::new().unwrap();
    let sample = tmp.path().join("sample.dcast");
    write_sample(&sample, false);
    let tag = |args: &[&str]| {
        let out = tmp.path().join("o.html");
        let mut a = vec!["export", sample.to_str().unwrap(), "-o", out.to_str().unwrap(), "--force"];
        a.extend_from_slice(args);
        assert_eq!(run(&a).status.code(), Some(0));
        let html = std::fs::read_to_string(&out).unwrap();
        let i = html.find("<domcast-player").unwrap();
        html[i..i + html[i..].find('>').unwrap()].to_string()
    };
    let all = tag(&[]);
    assert!(all.contains(" controls") && all.contains(" search"), "{all}");
    let none = tag(&["--no-controls", "--no-search"]);
    assert!(!none.contains("controls") && !none.contains("search"), "{none}");
    assert!(tag(&["--no-search"]).contains(" controls"));
}

#[test]
fn export_inlines_the_wrappers_local_scripts_and_styles() {
    let tmp = TempDir::new().unwrap();
    let sample = tmp.path().join("sample.dcast");
    write_sample(&sample, false);
    let dir = tmp.path().join("page");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("app.js"), "window.APP_MARK = 1;").unwrap();
    std::fs::write(dir.join("style.css"), ".stage { color: rgb(1, 2, 3) }").unwrap();
    std::fs::write(
        dir.join("index.html"),
        r#"<html><head><link rel="stylesheet" href="./style.css" /><script src="/player.min.js"></script></head>
<body><div class="stage"></div><script type="module" src="./app.js"></script></body></html>"#,
    )
    .unwrap();
    let out = tmp.path().join("o.html");
    let r = run(&["export", sample.to_str().unwrap(), "-o", out.to_str().unwrap(), "--wrapper", dir.join("index.html").to_str().unwrap()]);
    assert_eq!(r.status.code(), Some(0), "{}", String::from_utf8_lossy(&r.stderr));
    let html = std::fs::read_to_string(&out).unwrap();
    assert!(html.contains("<style>.stage { color: rgb(1, 2, 3) }</style>"));
    assert!(html.contains(r#"<script type="module">window.APP_MARK = 1;</script>"#));
    assert!(!html.contains("src=\"/player.min.js\"") && html.contains("__DOMCAST_DATA_URL__"));
    // A file the wrapper names but that isn't there is an error, not a broken page.
    std::fs::remove_file(dir.join("app.js")).unwrap();
    let r = run(&["export", sample.to_str().unwrap(), "-o", out.to_str().unwrap(), "--force", "--wrapper", dir.join("index.html").to_str().unwrap(), "--json"]);
    assert_eq!(r.status.code(), Some(3));
    let v: Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(v["error"]["code"], "WRAPPER_FILE_NOT_FOUND");
}

/// A wrapper with `<domcast-player steps>` is a click-through served by `play` and as one exported
/// file: `steps.min.js` is there in both, and the exported page waits at the first click in Chrome.
#[test]
fn a_wrapper_can_be_a_click_through() {
    let tmp = TempDir::new().unwrap();
    let sample = tmp.path().join("sample.dcast");
    write_sample(&sample, false);
    let page = tmp.path().join("index.html");
    std::fs::write(
        &page,
        r#"<html><head><script src="/player.min.js"></script><script src="/steps.min.js"></script></head><body>
<script>addEventListener("step", (e) => document.title = `waits at ${e.detail.index + 1}`, true); addEventListener("error", (e) => document.title = `error ${e.detail}`, true)</script>
<domcast-player src="/recording.dcast" steps></domcast-player></body></html>"#,
    )
    .unwrap();
    let steps = include_str!("../assets/steps.min.js").trim_end();

    let mut server = domcast_bin()
        .args(["play", sample.to_str().unwrap(), "--browser", "--port", "0", "--wrapper", page.to_str().unwrap()])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(server.stderr.take().unwrap()), &mut line).unwrap();
    let host = line.split("http://").nth(1).and_then(|s| s.split_whitespace().next()).expect(&line).to_string();
    let mut sock = std::net::TcpStream::connect(&host).unwrap();
    std::io::Write::write_all(&mut sock, format!("GET /steps.min.js HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).unwrap();
    let mut got = String::new();
    std::io::Read::read_to_string(&mut sock, &mut got).unwrap();
    let _ = server.kill();
    let _ = server.wait();
    assert!(got.starts_with("HTTP/1.1 200") && got.contains(steps), "{}", &got[..got.len().min(300)]);

    let out = tmp.path().join("o.html");
    let r = run(&["export", sample.to_str().unwrap(), "-o", out.to_str().unwrap(), "--wrapper", page.to_str().unwrap()]);
    assert_eq!(r.status.code(), Some(0), "{}", String::from_utf8_lossy(&r.stderr));
    let html = std::fs::read_to_string(&out).unwrap();
    assert!(html.contains("domcastSteps=") && !html.contains(".min.js\"></script>"));
    let Ok(chrome) = domcast_cdp::find_chrome_binary() else { return };
    // (Reduced motion: it goes to the step without playing, which --dump-dom has no frames for.)
    let mut c = Command::new(chrome);
    c.args(["--headless=new", "--mute-audio", "--force-prefers-reduced-motion", "--virtual-time-budget=5000", "--dump-dom"]);
    if std::env::var_os("CHROME_NO_SANDBOX").is_some() {
        c.arg("--no-sandbox");
    }
    let dom = c.arg(format!("--user-data-dir={}", tmp.path().join("prof").display())).arg(format!("file://{}", out.display())).output().unwrap();
    let dom = String::from_utf8_lossy(&dom.stdout);
    assert!(dom.contains("<title>waits at 1</title>"), "{}", &dom[dom.len().saturating_sub(300)..]);
}

#[test]
fn session_not_found_names_the_platform_sessions_dir() {
    let out = run(&["mark", "x", "--session", "no-such-session-7f3a", "--json"]);
    assert_eq!(out.status.code(), Some(3));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"]["code"], "SESSION_NOT_FOUND");
    let dir = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("domcast").join("sessions");
    let hint = v["error"]["hint"].as_str().unwrap();
    assert!(hint.contains(&dir.display().to_string()), "{hint}");
}
