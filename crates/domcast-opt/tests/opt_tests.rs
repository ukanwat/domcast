use domcast_format::*;
use domcast_opt::*;
use image::{ImageBuffer, ImageFormat, Rgb};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::Path;

fn base_archive(tree: DomNode, sheets: Vec<StyleSheetRecord>) -> DcastArchive {
    let doc = DcastDocument {
        v: 1,
        meta: DcastMeta {
            created_at: "2026-12-21T00:00:00Z".into(),
            generator: "domcast/1.0.0".into(),
            title: "Opt Test".into(),
            url: "https://app.example.com".into(),
            viewport: Viewport {
                w: 1280,
                h: 800,
                dpr: 1.0,
                extra: Default::default(),
            },
            color_scheme: ColorScheme::Light,
            duration_ms: 12000,
            pages: vec![PageEntry {
                t: 0,
                url: "https://app.example.com".into(),
                title: "Opt Test".into(),
                epoch: 0,
                extra: Default::default(),
            }],
            markers: vec![MarkerEntry {
                t: 2000,
                name: "step-1".into(),
                label: Some("Start".into()),
                target_id: None,
                data: None,
                extra: Default::default(),
            }],
            extra: Default::default(),
        },
        assets: BTreeMap::new(),
        audio: vec![],
        annotations: vec![],
        events: vec![DcastEvent::new(
            0,
            EventPayload::Kf(KfEvent {
                epoch: 0,
                frame: FrameSnapshot {
                    sizes: Vec::new(),
                    anims: Vec::new(),
                    trans: Vec::new(),
                    vstyle: Vec::new(),
                    fonts: None,
                    webfonts: Vec::new(),
                    url: "https://app.example.com".into(),
                    title: "Opt Test".into(),
                    vp: Viewport {
                        w: 1280,
                        h: 800,
                        dpr: 1.0,
                        extra: Default::default(),
                    },
                    color_scheme: Some(ColorScheme::Light),
                    scroll: [0.0, 0.0],
                    sheets,
                    adopted_sheets: vec![],
                    tree,
                    inputs: vec![],
                    top_layer: vec![],
                    scrollbar: None,
                    scrollbars: None,
                    opaque: Vec::new(),
                    extra: Default::default(),
                },
                extra: Default::default(),
            }),
        )],
        extra: Default::default(),
    };
    DcastArchive::new(doc)
}

fn make_test_png(w: u32, h: u32) -> Vec<u8> {
    let img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::from_fn(w, h, |x, y| {
        let band = ((x / 16) + (y / 16)) % 3;
        match band {
            0 => Rgb([20, 40, 200]),
            1 => Rgb([240, 240, 245]),
            _ => Rgb([30, 180, 120]),
        }
    });
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png).expect("encode png");
    buf.into_inner()
}

#[test]
fn optimize_dedup_gc_webp_css_fonts_and_keyframes() {
    let png_bytes = make_test_png(256, 256);
    let unused_bytes = vec![42u8; 1024];
    let svg_bytes = b"<svg xmlns='http://www.w3.org/2000/svg'><circle r='5'/></svg>".to_vec();

    // Load a real system TTF font if present on this machine.
    // Only fonts whose tables all survive subsetting are subset (no GSUB/GPOS/kern/fvar...).
    let font_candidates = [
        "/System/Library/Fonts/Supplemental/Andale Mono.ttf",
        "/System/Library/Fonts/Supplemental/Georgia.ttf",
        "/System/Library/Fonts/Geneva.ttf",
        "/System/Library/Fonts/Monaco.ttf",
    ];
    let real_font = font_candidates
        .iter()
        .find(|p| Path::new(p).exists())
        .and_then(|p| std::fs::read(p).ok());

    let mut archive = base_archive(DomNode::element(0, "#doc"), vec![]);
    let h_png = archive.add_asset(png_bytes.clone(), "image/png", None);
    let h_svg = archive.add_asset(svg_bytes.clone(), "image/svg+xml", None);
    let _h_unused = archive.add_asset(unused_bytes, "image/png", None);

    // Insert a deliberate duplicate under a non-canonical key to exercise SHA-256 dedup.
    let dup_key = "deadbeefdeadbeef".to_string();
    archive.assets.insert(dup_key.clone(), png_bytes.clone());
    archive.doc.assets.insert(
        dup_key.clone(),
        AssetEntry {
            off: 0,
            len: png_bytes.len() as u64,
            mime: "image/png".into(),
            orig_url: None,
            enc: None,
            extra: Default::default(),
        },
    );

    let h_font = real_font
        .as_ref()
        .map(|bytes| archive.add_asset(bytes.clone(), "font/ttf", None));

    let mut css = format!(
        r#"
        @font-face {{ font-family: "UsedFont"; src: url({}); }}
        body {{ font-family: "UsedFont", sans-serif; }}
        .btn:hover {{ background: #333; }}
        .btn:focus-visible {{ outline: 2px solid blue; }}
        "#,
        h_font
            .as_deref()
            .map(DcastArchive::asset_url)
            .unwrap_or_else(|| "local(sans-serif)".into())
    );
    if h_font.is_none() {
        css = css.replace("src: url(local(sans-serif));", "");
    }

    let tree = DomNode::Element {
        id: 0,
        tag: "#doc".into(),
        attrs: BTreeMap::new(),
        children: vec![DomNode::Element {
            id: 1,
            tag: "body".into(),
            attrs: BTreeMap::new(),
            children: vec![
                DomNode::Element {
                    id: 2,
                    tag: "p".into(),
                    attrs: BTreeMap::new(),
                    children: vec![DomNode::Text {
                        id: 3,
                        text: "Hello domcast!".into(),
                    }],
                    ns: None,
                },
                DomNode::Element {
                    id: 4,
                    tag: "img".into(),
                    attrs: BTreeMap::from([("src".into(), DcastArchive::asset_url(&h_png))]),
                    children: vec![],
                    ns: None,
                },
                DomNode::Element {
                    id: 5,
                    tag: "img".into(),
                    attrs: BTreeMap::from([("src".into(), DcastArchive::asset_url(&dup_key))]),
                    children: vec![],
                    ns: None,
                },
                DomNode::Element {
                    id: 6,
                    tag: "img".into(),
                    attrs: BTreeMap::from([("src".into(), DcastArchive::asset_url(&h_svg))]),
                    children: vec![],
                    ns: None,
                },
            ],
            ns: None,
        }],
        ns: None,
    };

    if let EventPayload::Kf(ref mut kf) = archive.doc.events[0].payload {
        kf.frame.tree = tree;
        kf.frame.sheets = vec![StyleSheetRecord {
            id: 1,
            css,
            media: None,
            disabled: None,
            adopted: None,
            extra: Default::default(),
        }];
    }

    // Add a late mutation so keyframe rebalancing inserts a periodic keyframe at >= 5000ms.
    archive.doc.events.push(DcastEvent::new(
        6000,
        EventPayload::Mut(MutEvent {
            epoch: 0,
            txt: vec![(3, "Updated text!".into())],
            ..Default::default()
        }),
    ));
    archive.doc.events.push(DcastEvent::new(
        12000,
        EventPayload::Mut(MutEvent {
            epoch: 0,
            txt: vec![(3, "Final text!".into())],
            ..Default::default()
        }),
    ));

    let (opt, stats) = optimize(&archive, &OptimizeOpts::default()).expect("optimize");

    assert!(stats.gc_removed_assets >= 1, "should GC unreferenced asset");
    assert!(stats.deduped_assets >= 1, "should dedup duplicate asset");
    assert!(stats.keyframes_inserted >= 2, "should insert periodic keyframes: {stats:?}");
    // A font with layout tables (kerning, ligatures): HarfBuzz's subsetter keeps its rendering
    // (the `harfbuzz` feature); without it, it is kept whole.
    if let Ok(arial) = std::fs::read("/System/Library/Fonts/Supplemental/Arial.ttf") {
        let sub = subset_font(&arial, "font/ttf", &collect_used_codepoints(&archive.doc));
        if cfg!(feature = "harfbuzz") {
            let (bytes, _) = sub.expect("layout-preserving subset");
            let face = ttf_parser::Face::parse(&bytes, 0).unwrap();
            assert!(face.tables().gpos.is_some() && face.tables().gsub.is_some(), "layout tables kept");
        } else {
            assert!(sub.is_none());
        }
    }
    assert!(opt.is_sanitized());

    // Verify SVG was NOT transcoded to WebP.
    assert!(
        opt.doc.assets.values().any(|a| a.mime == "image/svg+xml"),
        "SVG asset must be preserved verbatim"
    );

    // Interaction pseudo-classes stay as written (the player maps them at replay).
    if let EventPayload::Kf(kf) = &opt.doc.events[0].payload {
        let out_css = &kf.frame.sheets[0].css;
        assert!(out_css.contains(".btn:hover") && !out_css.contains("dc-hover"), "pseudo-states rewritten: {out_css}");
        assert!(out_css.contains("UsedFont"), "UsedFont should remain");
    } else {
        panic!("expected kf at 0");
    }

    // If a real system font was loaded, verify native subsetting dramatically shrunk it
    // AND produced a valid OpenType font mapping our exact recorded chars!
    if let Some(orig_font) = real_font {
        assert_eq!(stats.fonts_subsetted, 1, "real system font should subset cleanly");
        assert!(stats.font_bytes_saved > 0);
        let sub_entry = opt
            .doc
            .assets
            .iter()
            .find(|(_, a)| a.mime == "font/ttf" || a.mime == "font/otf")
            .expect("subsetted font asset present");
        let sub_bytes = &opt.assets[sub_entry.0];
        assert!(
            sub_bytes.len() < orig_font.len() / 2,
            "subset ({}) should be much smaller than orig ({})",
            sub_bytes.len(),
            orig_font.len()
        );
        let face = ttf_parser::Face::parse(sub_bytes, 0).expect("subsetted font must parse");
        for ch in ['H', 'e', 'l', 'o', 'd', 'm', 'c', 'a', 's', 't', '!'] {
            assert!(
                face.glyph_index(ch).is_some(),
                "subsetted font must map recorded char '{ch}'"
            );
        }
    }

    // Verify corrupt font bytes never crash and safely return None.
    let chars = collect_used_codepoints(&opt.doc);
    assert!(subset_font(b"not a real font at all", "font/ttf", &chars).is_none());
    assert!(subset_font(b"wOF2\x00\x01corrupt", "font/woff2", &chars).is_none());

    // Verify all invariants pass on the optimized archive AND it round-trips cleanly.
    let violations = verify_invariants(&opt);
    assert!(violations.is_empty(), "invariant violations: {violations:?}");
    let encoded = opt.encode().expect("encode");
    let decoded = DcastArchive::decode(&encoded).expect("decode");
    assert_eq!(decoded.doc.assets.len(), opt.doc.assets.len());

    // Verify state reconstruction after rebalancing matches final text at 12000ms.
    let dom = reconstruct_at(&decoded.doc, 12000).unwrap();
    assert_eq!(dom.text_content(2), "Final text!");
}

#[test]
fn patch_pii_redaction_remove_set_dry_run_and_verify_no_pii() {
    let tree = DomNode::Element {
        id: 0,
        tag: "#doc".into(),
        attrs: BTreeMap::new(),
        children: vec![DomNode::Element {
            id: 1,
            tag: "body".into(),
            attrs: BTreeMap::new(),
            children: vec![
                DomNode::Element {
                    id: 2,
                    tag: "div".into(),
                    attrs: BTreeMap::from([("class".into(), "user-email".into())]),
                    children: vec![DomNode::Text {
                        id: 3,
                        text: "alice@secretcorp.com".into(),
                    }],
                    ns: None,
                },
                DomNode::Element {
                    id: 4,
                    tag: "span".into(),
                    attrs: BTreeMap::from([("class".into(), "api-key".into())]),
                    children: vec![DomNode::Text {
                        id: 5,
                        text: "sk-proj1234567890abcdefghijklmnop".into(),
                    }],
                    ns: None,
                },
                DomNode::Element {
                    id: 6,
                    tag: "div".into(),
                    attrs: BTreeMap::from([("class".into(), "cookie-banner".into())]),
                    children: vec![DomNode::Text {
                        id: 7,
                        text: "Accept cookies".into(),
                    }],
                    ns: None,
                },
                DomNode::Element {
                    id: 8,
                    tag: "div".into(),
                    attrs: BTreeMap::from([("class".into(), "pricing-card".into())]),
                    children: vec![DomNode::Text {
                        id: 9,
                        text: "Pro $99.00".into(),
                    }],
                    ns: None,
                },
                DomNode::Element {
                    id: 10,
                    tag: "p".into(),
                    attrs: BTreeMap::new(),
                    children: vec![DomNode::Text {
                        id: 11,
                        text: "Card 4532 0151 1283 0366".into(),
                    }],
                    ns: None,
                },
            ],
            ns: None,
        }],
        ns: None,
    };

    let mut archive = base_archive(tree, vec![]);
    archive.doc.events.push(DcastEvent::new(
        1000,
        EventPayload::Log(LogEvent {
            lvl: LogLevel::Info,
            text: "token=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U".into(),
            extra: Default::default(),
        }),
    ));
    archive.doc.events.push(DcastEvent::new(
        2000,
        EventPayload::Net(NetEvent {
            method: "POST".into(),
            url: "https://api.example.com/auth".into(),
            status: 200,
            dur_ms: 35,
            req_bytes: None,
            res_bytes: None,
            req_body: Some("ghp_1234567890abcdefghij123456".into()),
            res_body: Some("aws=AKIAIOSFODNN7EXAMPLE".into()),
            extra: Default::default(),
        }),
    ));

    // Confirm verify_no_pii catches all leak classes.
    let leaks = verify_no_pii(&archive);
    let kinds: Vec<PiiKind> = leaks.iter().map(|f| f.kind).collect();
    assert!(kinds.contains(&PiiKind::Email), "should catch email: {leaks:?}");
    assert!(kinds.contains(&PiiKind::Jwt), "should catch JWT: {leaks:?}");
    assert!(kinds.contains(&PiiKind::ApiKey), "should catch API keys: {leaks:?}");
    assert!(kinds.contains(&PiiKind::CreditCard), "should catch Luhn card: {leaks:?}");

    let spec = PatchSpec {
        ops: vec![
            PatchOp::Redact {
                selector: Some(".api-key".into()),
                pattern: None,
                placeholder: Some("••••-••••".into()),
                blur_class: Some("dc-redacted".into()),
                blur: false,
                range: None,
            },
            PatchOp::Replace {
                pattern: "alice@secretcorp.com".into(),
                with: "demo@acme.dev".into(),
                selector: None,
                range: None,
            },
            PatchOp::Replace {
                pattern: "re:/eyJ[A-Za-z0-9_-]+\\.eyJ[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+/".into(),
                with: "[JWT-REDACTED]".into(),
                selector: None,
                range: None,
            },
            PatchOp::Replace {
                pattern: "re:/(?:ghp_[A-Za-z0-9]{20,}|AKIA[0-9A-Z]{16})/".into(),
                with: "[KEY-REDACTED]".into(),
                selector: None,
                range: None,
            },
            PatchOp::Redact {
                selector: None,
                pattern: Some("re:/4532[ -]?0151[ -]?1283[ -]?0366/".into()),
                placeholder: Some("•••• •••• •••• 0000".into()),
                blur_class: None,
                blur: false,
                range: None,
            },
            PatchOp::Remove {
                selector: ".cookie-banner".into(),
                range: None,
            },
            PatchOp::Set {
                selector: ".pricing-card".into(),
                attr: "data-featured".into(),
                value: Some("true".into()),
                range: None,
            },
        ],
    };

    // Dry run must NOT mutate archive!
    let dry = patch(&mut archive, &spec, &PatchOpts { dry_run: true }).unwrap();
    assert!(!dry.applied);
    assert!(dry.total_matches >= 7);
    assert!(!verify_no_pii(&archive).is_empty(), "dry_run must not mutate archive");

    // Apply patch for real.
    let real = patch(&mut archive, &spec, &PatchOpts { dry_run: false }).unwrap();
    assert!(real.applied);
    assert_eq!(real.total_matches, dry.total_matches);

    // Replace demo@acme.dev? Wait: demo@acme.dev IS an email so verify_no_pii will flag it!
    // Redact it cleanly to prove verify_no_pii returns 0 findings.
    let final_spec = PatchSpec {
        ops: vec![PatchOp::Redact {
            selector: Some(".user-email".into()),
            pattern: None,
            placeholder: Some("[email]".into()),
            blur_class: None,
            blur: false,
            range: None,
        }],
    };
    patch(&mut archive, &final_spec, &PatchOpts::default()).unwrap();

    let after = verify_no_pii(&archive);
    assert!(after.is_empty(), "expected 0 PII findings after redaction, got: {after:?}");

    // Confirm cookie banner removed and pricing card attribute set.
    let dom = reconstruct_at(&archive.doc, 0).unwrap();
    assert!(dom.query_selector_all(".cookie-banner").unwrap().is_empty());
    let featured = dom.query_selector_all(".pricing-card[data-featured='true']").unwrap();
    assert_eq!(featured, vec![8]);
}

#[test]
fn edit_trim_cut_compress_idle_speed_and_audio() {
    // A document's text lives in its element (a text child of the document fails `verify`).
    let tree = DomNode::Element {
        id: 0,
        tag: "#doc".into(),
        attrs: BTreeMap::new(),
        children: vec![DomNode::Element {
            id: 2,
            tag: "html".into(),
            attrs: BTreeMap::new(),
            children: vec![DomNode::Text {
                id: 1,
                text: "t0".into(),
            }],
            ns: None,
        }],
        ns: None,
    };
    let mut archive = base_archive(tree, vec![]);
    archive.doc.events.push(DcastEvent::new(
        1000,
        EventPayload::Mut(MutEvent {
            epoch: 0,
            txt: vec![(1, "t1".into())],
            ..Default::default()
        }),
    ));
    archive.doc.events.push(DcastEvent::new(
        5000,
        EventPayload::Mut(MutEvent {
            epoch: 0,
            txt: vec![(1, "t5".into())],
            ..Default::default()
        }),
    ));
    archive.doc.events.push(DcastEvent::new(
        9000,
        EventPayload::Mut(MutEvent {
            epoch: 0,
            txt: vec![(1, "t9".into())],
            ..Default::default()
        }),
    ));

    // Trim 1000..9000 -> length 8000, start kf synthesized with "t1".
    let trimmed = edit(
        &archive,
        &EditOpts {
            trim: Some((1000, 9000)),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(trimmed.doc.meta.duration_ms, 8000);
    assert_eq!(reconstruct_at(&trimmed.doc, 0).unwrap().text_content(1), "t1");
    assert_eq!(reconstruct_at(&trimmed.doc, 8000).unwrap().text_content(1), "t9");

    // Cut 2000..6000 from trimmed -> length 4000, bridge kf preserves "t5" at t=2000.
    let cut = edit(
        &trimmed,
        &EditOpts {
            cuts: vec![(2000, 6000)],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(cut.doc.meta.duration_ms, 4000);
    assert_eq!(reconstruct_at(&cut.doc, 2000).unwrap().text_content(1), "t5");
    assert_eq!(reconstruct_at(&cut.doc, 4000).unwrap().text_content(1), "t9");

    // Compress idle pauses > 1500ms down to 500ms.
    let compressed = edit(
        &archive,
        &EditOpts {
            compress_idle: Some((1500, 500)),
            ..Default::default()
        },
    )
    .unwrap();
    // Gaps were 1000, 4000 (->500), 4000 (->500) => last event at 2000; the trailing idle
    // 9000..12000 (meta.duration_ms) is compressed too (->500) => 2500.
    assert_eq!(compressed.doc.events.last().unwrap().t, 2000);
    assert_eq!(compressed.doc.meta.duration_ms, 2500);

    // Global 2x speed + add audio track.
    let fast = edit(
        &archive,
        &EditOpts {
            speed: Some(2.0),
            audio_additions: vec![AudioAddition {
                bytes: vec![1, 2, 3, 4],
                mime: "audio/ogg; codecs=opus".into(),
                start_ms: 0,
                kind: AudioKind::Narration,
                gain: Some(1.0),
            }],
            ..Default::default()
        },
    )
    .unwrap();
    // 12000 ms (meta.duration_ms, events end at 9000) at 2x.
    assert_eq!(fast.doc.events.last().unwrap().t, 4500);
    assert_eq!(fast.doc.meta.duration_ms, 6000);
    assert!(fast.has_audio());
    assert_eq!(fast.doc.audio.len(), 1);
    assert!(verify_invariants(&fast).is_empty(), "{:?}", verify_invariants(&fast));
}

#[test]
fn concat_stitches_epochs_timestamps_and_dedups_assets() {
    let shared = vec![7u8; 32];
    let mut a1 = base_archive(DomNode::text(1, "Part One"), vec![]);
    a1.doc.meta.duration_ms = 3000;
    let h = a1.add_asset(shared.clone(), "image/webp", None);
    a1.sanitize();

    let mut a2 = base_archive(DomNode::text(1, "Part Two"), vec![]);
    a2.doc.meta.duration_ms = 4000;
    let h2 = a2.add_asset(shared, "image/webp", None);
    assert_eq!(h, h2);
    a2.doc.audio.push(AudioTrack {
        id: "nar".into(),
        asset: h2,
        start_ms: 500,
        offset_ms: None,
        dur_ms: None,
        rate: None,
        gain: None,
        kind: AudioKind::Mic,
        extra: Default::default(),
    });
    a2.sanitize();

    let stitched = concat(vec![a1, a2]).expect("concat");
    assert_eq!(stitched.doc.meta.duration_ms, 7000);
    assert_eq!(stitched.doc.assets.len(), 1, "shared asset must be deduplicated");
    assert_eq!(stitched.doc.meta.pages.len(), 2);
    assert_eq!(stitched.doc.meta.pages[1].t, 3000);
    assert_eq!(stitched.doc.meta.pages[1].epoch, 1);
    assert_eq!(stitched.doc.audio[0].start_ms, 3500);
    assert!(stitched.is_sanitized());
    assert!(stitched.has_audio());

    assert_eq!(reconstruct_at(&stitched.doc, 0).unwrap().text_content(1), "Part One");
    assert_eq!(reconstruct_at(&stitched.doc, 3000).unwrap().text_content(1), "Part Two");
    assert!(verify_invariants(&stitched).is_empty());
}

#[test]
fn verify_no_pii_ignores_non_luhn_and_patch_handles_range_scoped_mutation() {
    let tree = DomNode::Element {
        id: 0,
        tag: "#doc".into(),
        attrs: BTreeMap::new(),
        children: vec![DomNode::Element {
            id: 1,
            tag: "span".into(),
            attrs: BTreeMap::from([("class".into(), "secret".into())]),
            children: vec![DomNode::Text {
                id: 2,
                text: "Order 1234567890123456".into(), // fails Luhn check
            }],
            ns: None,
        }],
        ns: None,
    };
    let mut archive = base_archive(tree, vec![]);
    assert!(
        verify_no_pii(&archive).is_empty(),
        "non-Luhn 16-digit order number must not trigger credit card finding"
    );

    archive.doc.events.push(DcastEvent::new(
        3000,
        EventPayload::Mut(MutEvent {
            epoch: 0,
            txt: vec![(2, "Order LEAK".into())],
            ..Default::default()
        }),
    ));
    let spec = PatchSpec {
        ops: vec![PatchOp::Replace {
            pattern: "LEAK".into(),
            with: "SAFE".into(),
            selector: Some(".secret".into()),
            range: Some([2000, 4000]),
        }],
    };
    let report = patch(&mut archive, &spec, &PatchOpts::default()).unwrap();
    assert_eq!(report.total_matches, 1);
    assert_eq!(reconstruct_at(&archive.doc, 3000).unwrap().text_content(1), "Order SAFE");
}

#[test]
fn edit_piecewise_speed_ranges() {
    let mut archive = base_archive(DomNode::text(1, "start"), vec![]);
    archive.doc.events.push(DcastEvent::new(
        4000,
        EventPayload::Mark(MarkEvent {
            name: "mid".into(),
            label: None,
            id: None,
            sel: None,
            data: None,
            extra: Default::default(),
        }),
    ));
    archive.doc.events.push(DcastEvent::new(
        8000,
        EventPayload::Mark(MarkEvent {
            name: "end".into(),
            label: None,
            id: None,
            sel: None,
            data: None,
            extra: Default::default(),
        }),
    ));
    // 0..4000 at 1x -> 4000ms; 4000..8000 at 4x -> 1000ms; trailing 8000..12000
    // (meta.duration_ms) at 1x -> 4000ms; total 9000ms.
    let sped = edit(
        &archive,
        &EditOpts {
            speed_ranges: vec![(4000, 8000, 4.0)],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(sped.doc.events[1].t, 4000);
    assert_eq!(sped.doc.events[2].t, 5000);
    assert_eq!(sped.doc.meta.duration_ms, 9000);
}

#[test]
fn redact_pii_clears_every_verify_no_pii_finding_and_keeps_non_luhn_digits() {
    let tree = DomNode::Element {
        id: 0,
        tag: "#doc".into(),
        attrs: BTreeMap::new(),
        children: vec![DomNode::Element {
            id: 1,
            tag: "p".into(),
            attrs: BTreeMap::from([("title".into(), "bob@corp.io".into())]),
            children: vec![DomNode::Text {
                id: 2,
                text: "Card 4532 0151 1283 0366, order 1234567890123456, key AKIAIOSFODNN7EXAMPLE".into(),
            }],
            ns: None,
        }],
        ns: None,
    };
    let mut archive = base_archive(tree, vec![]);
    archive.doc.events.push(DcastEvent::new(
        1000,
        EventPayload::Log(LogEvent {
            lvl: LogLevel::Info,
            text: "user alice@secretcorp.com cost $5".into(),
            extra: Default::default(),
        }),
    ));
    assert_eq!(verify_no_pii(&archive).len(), 4);

    let report = redact_pii(&mut archive).unwrap();
    assert_eq!(report.total_matches, 4);
    assert!(verify_no_pii(&archive).is_empty());
    let dom = reconstruct_at(&archive.doc, 0).unwrap();
    assert_eq!(
        dom.text_content(1),
        "Card [REDACTED], order 1234567890123456, key [REDACTED]"
    );
    let EventPayload::Log(log) = &archive.doc.events[1].payload else {
        panic!("expected log event");
    };
    // `$` in surrounding text is kept literally.
    assert_eq!(log.text, "user [REDACTED] cost $5");
}

#[test]
fn compress_idle_opts_caps_target() {
    assert_eq!(compress_idle_opts(900), (900, 300));
    assert_eq!(compress_idle_opts(3000), (3000, 500));
}

/// Optimizing an optimized file changes nothing (no growth on a second pass).
#[test]
fn optimize_is_idempotent() {
    let tree = DomNode::Element {
        id: 1,
        tag: "#doc".into(),
        attrs: BTreeMap::new(),
        children: vec![DomNode::Element { id: 2, tag: "html".into(), attrs: BTreeMap::new(), children: vec![], ns: None }],
        ns: None,
    };
    let css = ".link, .link:active, .link:focus, .link:hover, .link:link { color: red } a:focus-visible { outline: 2px solid } @media (hover: hover) { .b:hover > .c:focus { x: y } }";
    let sheets = vec![StyleSheetRecord { id: 1, css: css.into(), media: None, disabled: None, adopted: None, extra: Default::default() }];
    let once = optimize(&base_archive(tree, sheets), &OptimizeOpts::default()).unwrap().0;
    let twice = optimize(&once, &OptimizeOpts::default()).unwrap().0;
    assert_eq!(serde_json::to_string(&twice.doc).unwrap(), serde_json::to_string(&once.doc).unwrap());
    assert!(twice.encode().unwrap().len() <= once.encode().unwrap().len());
}

#[test]
fn trim_and_cut_carry_tile_chains_and_media_state() {
    let tree = DomNode::Element { id: 0, tag: "#doc".into(), attrs: BTreeMap::new(), children: vec![], ns: None };
    let mut archive = base_archive(tree, vec![]);
    let tile = |t: u64, a: &str, key: bool| {
        let json = format!(r#"[{t},"tile",{{"epoch":0,"id":5,"w":64,"h":32,"a":"{a}"{}}}]"#, if key { r#","key":true,"codec":"vp09.00.21.08.01.06.06.06.00""# } else { "" });
        serde_json::from_str::<DcastEvent>(&json).unwrap()
    };
    for (i, t) in [0u64, 100, 2000, 2100, 2200, 4000].into_iter().enumerate() {
        archive.doc.events.push(tile(t, &format!("{i:016x}"), t % 2000 == 0));
    }
    archive.doc.events.push(serde_json::from_str(r#"[50,"media",{"epoch":0,"id":9,"k":"play","ct":1.0,"p":false,"r":2.0}]"#).unwrap());
    archive.doc.events.push(DcastEvent::new(5000, EventPayload::Mark(MarkEvent { name: "end".into(), label: None, id: None, sel: None, data: None, extra: Default::default() })));
    archive.doc.events.sort_by_key(|e| e.t);

    let tiles_at0 = |a: &DcastArchive| -> Vec<String> {
        a.doc.events.iter().filter(|e| e.t == 0).filter_map(|e| match &e.payload {
            EventPayload::Tile(t) => t.a.clone(),
            _ => None,
        }).collect()
    };
    // Trim from 2150: the chain is the key at 2000 plus the delta at 2100.
    let out = edit(&archive, &EditOpts { trim: Some((2150, 5000)), ..Default::default() }).unwrap();
    assert_eq!(tiles_at0(&out), vec![format!("{:016x}", 2), format!("{:016x}", 3)]);
    let media = out.doc.events.iter().find_map(|e| match &e.payload {
        EventPayload::Media(m) if e.t == 0 => Some(m.ct),
        _ => None,
    });
    assert!((media.unwrap() - (1.0 + 2.1 * 2.0)).abs() < 1e-9, "ct advanced to the cut: {media:?}");

    // Cut [150, 2150]: the bridge at 150 carries the same chain.
    let out = edit(&archive, &EditOpts { cuts: vec![(150, 2150)], ..Default::default() }).unwrap();
    let at150: Vec<String> = out.doc.events.iter().filter(|e| e.t == 150).filter_map(|e| match &e.payload {
        EventPayload::Tile(t) => t.a.clone(),
        _ => None,
    }).collect();
    assert_eq!(at150, vec![format!("{:016x}", 2), format!("{:016x}", 3)]);
}

/// The library's trim is the intersection with the recording too.
#[test]
fn trim_past_the_end_ends_at_the_end() {
    let tree = DomNode::Element { id: 1, tag: "#doc".into(), attrs: BTreeMap::new(), children: vec![], ns: None };
    let a = base_archive(tree, vec![]);
    let d = a.doc.computed_duration_ms();
    assert!(d > 10);
    let out = edit(&a, &EditOpts { trim: Some((d / 2, 999_000)), ..Default::default() }).unwrap();
    assert_eq!(out.doc.meta.duration_ms, d - d / 2);
    assert!(edit(&a, &EditOpts { trim: Some((d + 1, d + 5)), ..Default::default() }).is_err());
}

/// Stylesheet text is stored as `text/css` assets; redaction still sees it (sheet records,
/// `<style>` text, `css` events), including `url()` values, and the file keeps no old text.
#[test]
fn redaction_rewrites_css_urls_in_stylesheet_text_stored_as_assets() {
    let leak = "https://cdn.example.com/u/alice-8f3a.png";
    let css = format!(".avatar{{background:url({leak})}}");
    let tree = DomNode::Element {
        id: 0,
        tag: "#doc".into(),
        attrs: BTreeMap::new(),
        children: vec![DomNode::Element {
            id: 1,
            tag: "style".into(),
            attrs: BTreeMap::new(),
            children: vec![DomNode::Text { id: 2, text: css.clone() }],
            ns: None,
        }],
        ns: None,
    };
    let sheet = StyleSheetRecord { id: 7, css: css.clone(), media: None, disabled: None, adopted: None, extra: Default::default() };
    let mut archive = base_archive(tree, vec![sheet]);
    let css_ev = |op, css: Option<String>, rule: Option<String>| {
        EventPayload::Css(CssEvent { epoch: 0, op, sheet_id: Some(7), css, idx: rule.as_ref().map(|_| 0), rule, owner_id: None, sheet_ids: None, extra: Default::default() })
    };
    archive.doc.events.push(DcastEvent::new(1000, css_ev(CssOp::Replace, Some(format!("{css}p{{}}")), None)));
    archive.doc.events.push(DcastEvent::new(2000, css_ev(CssOp::Insert, None, Some(css.clone()))));

    // As a file: stylesheet text on disk is assets.
    let bytes = archive.encode().unwrap();
    let mut archive = DcastArchive::decode(&bytes).unwrap();
    let spec = PatchSpec {
        ops: vec![PatchOp::Redact {
            selector: None,
            pattern: Some("re:/u/alice-[0-9a-f]+\\.png/".into()),
            placeholder: Some("redacted.png".into()),
            blur_class: None,
            blur: false,
            range: None,
        }],
    };
    let report = patch(&mut archive, &spec, &PatchOpts::default()).unwrap();
    assert_eq!(report.total_matches, 4, "sheet record, <style> text, replaced sheet, inserted rule");

    let out = archive.encode().unwrap();
    let back = DcastArchive::decode(&out).unwrap();
    let mut texts = Vec::new();
    for_each_sheet_text(&mut back.doc.clone(), |v| texts.push(v.clone()));
    assert_eq!(texts.len(), 3);
    assert!(texts.iter().all(|t| t.contains("cdn.example.com/redacted.png") && !t.contains("alice")), "{texts:?}");
    // Nothing of the old text anywhere in the file: not in the document, not in the assets.
    let meta_len = u32::from_le_bytes(out[8..12].try_into().unwrap()) as usize;
    let mut json = String::new();
    std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(&out[HEADER_LEN..HEADER_LEN + meta_len]), &mut json).unwrap();
    assert!(!json.contains("alice"));
    assert!(!out[HEADER_LEN + meta_len..].windows(5).any(|w| w == b"alice"));
    assert!(back.doc.assets.is_empty(), "in memory the text is inline");
}

/// The platform fonts of nested frames are used assets: optimizing keeps them (and points the
/// rules at the subset), in the frame and in `mut.frameFonts`.
#[test]
fn optimize_keeps_the_fonts_of_nested_frames() {
    let Some(font) = ["/System/Library/Fonts/Supplemental/Andale Mono.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"].iter().find_map(|p| std::fs::read(p).ok()) else {
        return; // a host without fonts
    };
    let frame = |fonts: Option<String>| -> DomNode {
        serde_json::from_value(serde_json::json!([10, "iframe", {}, [[11, "#f", { "url": "https://e.test/f", "title": "", "vp": { "w": 10, "h": 10, "dpr": 1 }, "scroll": [0, 0], "sheets": [], "fonts": fonts, "tree": [12, "p", {}, [[13, "#t", "hello"]]] }]]])).unwrap()
    };
    for later in [false, true] {
        let mut archive = base_archive(DomNode::text(1, "x"), vec![]);
        let rules = format!("@font-face{{font-family:\"F\";src:url(\"dcast://a/{}\")}}", archive.add_asset(font.clone(), "font/ttf", None));
        let EventPayload::Kf(kf) = &mut archive.doc.events[0].payload else { panic!("a keyframe first") };
        kf.frame.tree = frame((!later).then(|| rules.clone()));
        let epoch = kf.epoch;
        if later {
            archive.doc.events.push(DcastEvent::new(100, EventPayload::Mut(MutEvent { epoch, frame_fonts: vec![(11, rules.clone())], ..Default::default() })));
        }
        let (out, _) = optimize(&archive, &OptimizeOpts::default()).unwrap();
        let text = serde_json::to_string(&out.doc.events).unwrap();
        let refs: Vec<&str> = text.split("dcast://a/").skip(1).map(|s| &s[..16]).collect();
        assert!(!refs.is_empty() && refs.iter().all(|h| out.assets.contains_key(*h)), "later {later}: {refs:?}");
        assert!(refs.iter().all(|h| out.assets[*h].len() < font.len()), "subset");
    }
}

fn el(id: u32, tag: &str, attrs: &[(&str, &str)], children: Vec<DomNode>) -> DomNode {
    DomNode::Element { id, tag: tag.into(), attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), children, ns: None }
}

fn text(id: u32, t: &str) -> DomNode {
    DomNode::Text { id, text: t.into() }
}

/// The recorder packs the font files the browser loaded, and the browser loads a face only when
/// text needs it: which fonts are used is recorded, not to be guessed from how CSS names them.
#[test]
fn every_recorded_font_stays_however_the_page_names_it() {
    let faces = ["Short", "Var", "Var Short", "Attr", "Escaped", "Two Words", "Late"];
    let mut a = base_archive(DomNode::element(0, "#doc"), vec![]);
    let mut css = String::new();
    let mut keys = Vec::new();
    for f in faces {
        let k = a.add_asset(format!("wOF2 bytes of {f}").into_bytes(), "font/woff2", None);
        css.push_str(&format!("@font-face{{font-family:\"{f}\";src:url({})}}\n", DcastArchive::asset_url(&k)));
        keys.push(k);
    }
    css.push_str(":root{--s:Var;--t:\"Var Short\";--w:Two} a{font:600 40px/1 Short,serif} b{font-family:var(--s)} i{font:italic 1em var(--t)} u{font-family:Esc\\61 ped} s{font-family:var(--w) Words}");
    let EventPayload::Kf(kf) = &mut a.doc.events[0].payload else { unreachable!() };
    kf.frame.tree = el(0, "#doc", &[], vec![el(1, "style", &[], vec![text(2, &css)]), el(3, "text", &[("font-family", "Attr")], vec![text(4, "x")])]);
    a.doc.events.push(DcastEvent::new(100, EventPayload::Mut(MutEvent { attr: vec![(3, "style".into(), Some("font:1em Late".into()))], ..Default::default() })));
    let (out, _) = optimize(&a, &OptimizeOpts::default()).unwrap();
    let json = serde_json::to_string(&out.doc.events).unwrap();
    for (f, k) in faces.iter().zip(&keys) {
        assert!(json.contains(&format!("@font-face{{font-family:\\\"{f}\\\"")), "the {f} face is gone");
        assert!(out.assets.contains_key(k), "the {f} font is gone");
    }
}

/// Text is drawn with characters found nowhere in the DOM's text: generated content, list
/// markers, upper-cased or composed text, the ellipsis of a cut line. A subset keeps them.
#[test]
fn the_characters_css_draws_are_used() {
    let mut a = base_archive(DomNode::element(0, "#doc"), vec![]);
    let css = "p{text-transform:uppercase} p::before{content:\"\\201C\"} i::after{content:'\\3C0'} ol{list-style:hebrew}";
    let EventPayload::Kf(kf) = &mut a.doc.events[0].payload else { unreachable!() };
    kf.frame.tree = el(0, "#doc", &[], vec![el(1, "style", &[], vec![text(2, css)]), el(3, "p", &[("data-x", "\u{42f}")], vec![text(4, "z\u{e9}e\u{301}\u{3c9}")])]);
    let used = collect_used_codepoints(&a.doc);
    for c in "z\u{e9}Z\u{c9}\u{3a9}\u{42f}\u{201c}\u{3c0}\u{5d0}\u{2026}\u{2022}0123456789.".chars() {
        assert!(used.contains(&c), "{c:?}");
    }
    assert!(!used.contains(&'\u{e51}') && !used.contains(&'\u{4e00}'), "only what can be drawn");
}

/// An asset is used if its key stands anywhere in the recording, in whatever event or field: a
/// kind of event opt has no code for keeps its bytes, and follows a key that changes.
#[test]
fn assets_named_anywhere_stay_and_are_followed() {
    let mut a = base_archive(DomNode::element(0, "#doc"), vec![]);
    let png = a.add_asset(make_test_png(256, 256), "image/png", None);
    let snd = a.add_asset(b"opus packets".to_vec(), "audio/x-opus-packets", None);
    let new = a.add_asset(b"of a later version".to_vec(), "application/octet-stream", None);
    let EventPayload::Kf(kf) = &mut a.doc.events[0].payload else { unreachable!() };
    kf.frame.tree = el(0, "#doc", &[], vec![el(1, "style", &[], vec![text(2, "p{}")])]);
    kf.frame.extra.insert("later".into(), serde_json::json!(new));
    a.doc.events.push(DcastEvent::new(100, EventPayload::Mut(MutEvent { txt: vec![(2, format!("p{{background:url({})}}", DcastArchive::asset_url(&png)))], ..Default::default() })));
    a.doc.events.push(DcastEvent::new(100, EventPayload::Aud(AudEvent { a: snd.clone(), codec: "opus".into(), sr: 48000, ch: 1, d: 20, f: 20, extra: Default::default() })));
    let (out, stats) = optimize(&a, &OptimizeOpts::default()).unwrap();
    assert!(out.assets.contains_key(&snd) && out.assets.contains_key(&new), "{:?}", out.doc.assets);
    assert_eq!(stats.webp_converted, 1);
    let webp = out.doc.assets.iter().find(|(_, e)| e.mime == "image/webp").map(|(k, _)| k.clone()).expect("the image");
    let json = serde_json::to_string(&out.doc.events).unwrap();
    assert!(json.contains(&webp) && !json.contains(&png) && !out.assets.contains_key(&png), "the style text still names the PNG");
}
