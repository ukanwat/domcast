use domcast_format::*;
use std::collections::BTreeMap;

fn make_base_doc(tree: DomNode, sheets: Vec<StyleSheetRecord>) -> DcastDocument {
    DcastDocument {
        v: 1,
        meta: DcastMeta {
            created_at: "2026-12-21T00:00:00Z".into(),
            generator: "domcast/1.0.0".into(),
            title: "Demo App".into(),
            url: "https://app.example.com/login".into(),
            viewport: Viewport {
                w: 1280,
                h: 800,
                dpr: 2.0,
                extra: Default::default(),
            },
            color_scheme: ColorScheme::Dark,
            duration_ms: 5000,
            pages: vec![PageEntry {
                t: 0,
                url: "https://app.example.com/login".into(),
                title: "Demo App".into(),
                epoch: 0,
                extra: Default::default(),
            }],
            markers: vec![],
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
                    url: "https://app.example.com/login".into(),
                    title: "Demo App".into(),
                    vp: Viewport {
                        w: 1280,
                        h: 800,
                        dpr: 2.0,
                        extra: Default::default(),
                    },
                    color_scheme: Some(ColorScheme::Dark),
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
    }
}

fn simple_tree() -> DomNode {
    let mut email_attrs = BTreeMap::new();
    email_attrs.insert("id".into(), "email".into());
    email_attrs.insert("type".into(), "email".into());
    email_attrs.insert("name".into(), "email".into());
    email_attrs.insert("placeholder".into(), "Email address".into());

    let mut btn_attrs = BTreeMap::new();
    btn_attrs.insert("id".into(), "save-btn".into());
    btn_attrs.insert("class".into(), "btn primary".into());

    let mut svg_attrs = BTreeMap::new();
    svg_attrs.insert("viewBox".into(), "0 0 24 24".into());

    let mut link_attrs = BTreeMap::new();
    link_attrs.insert("href".into(), "https://docs.example.com".into());

    DomNode::Element {
        id: 0,
        tag: "#doc".into(),
        attrs: BTreeMap::new(),
        children: vec![
            DomNode::Doctype {
                id: 1,
                name: "html".into(),
            },
            DomNode::Element {
                id: 2,
                tag: "html".into(),
                attrs: BTreeMap::new(),
                children: vec![DomNode::Element {
                    id: 3,
                    tag: "body".into(),
                    attrs: BTreeMap::new(),
                    children: vec![
                        DomNode::Element {
                            id: 4,
                            tag: "h1".into(),
                            attrs: BTreeMap::new(),
                            children: vec![DomNode::Text {
                                id: 5,
                                text: "Welcome to Acme".into(),
                            }],
                            ns: None,
                        },
                        DomNode::Element {
                            id: 6,
                            tag: "form".into(),
                            attrs: BTreeMap::new(),
                            children: vec![
                                DomNode::Element {
                                    id: 7,
                                    tag: "input".into(),
                                    attrs: email_attrs,
                                    children: vec![],
                                    ns: None,
                                },
                                DomNode::Element {
                                    id: 8,
                                    tag: "button".into(),
                                    attrs: btn_attrs,
                                    children: vec![DomNode::Text {
                                        id: 9,
                                        text: "Save".into(),
                                    }],
                                    ns: None,
                                },
                            ],
                            ns: None,
                        },
                        DomNode::Element {
                            id: 10,
                            tag: "svg".into(),
                            attrs: svg_attrs,
                            children: vec![DomNode::Element {
                                id: 11,
                                tag: "path".into(),
                                attrs: BTreeMap::from([("d".into(), "M0 0h24v24H0z".into())]),
                                children: vec![],
                                ns: Some(Namespace::Svg),
                            }],
                            ns: Some(Namespace::Svg),
                        },
                        DomNode::Element {
                            id: 12,
                            tag: "a".into(),
                            attrs: link_attrs,
                            children: vec![DomNode::Text {
                                id: 13,
                                text: "Docs".into(),
                            }],
                            ns: None,
                        },
                        DomNode::ShadowRoot {
                            id: 14,
                            mode: ShadowMode::Open,
                            sheets: vec![1],
                            children: vec![DomNode::Element {
                                id: 15,
                                tag: "p".into(),
                                attrs: BTreeMap::new(),
                                children: vec![DomNode::Text {
                                    id: 16,
                                    text: "Inside shadow".into(),
                                }],
                                ns: None,
                            }],
                        },
                    ],
                    ns: None,
                }],
                ns: None,
            },
        ],
        ns: None,
    }
}

#[test]
fn binary_roundtrip_and_asset_offsets() {
    let mut doc = make_base_doc(
        simple_tree(),
        vec![StyleSheetRecord {
            id: 1,
            css: "body { color: #111; }".into(),
            media: None,
            disabled: None,
            adopted: Some(true),
            extra: Default::default(),
        }],
    );

    let mut archive = DcastArchive::new(doc.clone());
    let img_a = vec![1u8, 2, 3, 4, 5, 6];
    let img_b = vec![9u8, 8, 7, 6];
    let h_a1 = archive.add_asset(img_a.clone(), "image/webp", Some("https://cdn/a.webp".into()));
    let h_a2 = archive.add_asset(img_a.clone(), "image/webp", None);
    let h_b = archive.add_asset(img_b.clone(), "image/png", None);
    assert_eq!(h_a1, h_a2, "identical asset bytes must deduplicate");
    assert_eq!(h_a1.len(), 16);
    assert_ne!(h_a1, h_b);

    // Reference asset from CSS & add an audio track + trace event to verify header flags.
    if let EventPayload::Kf(ref mut kf) = archive.doc.events[0].payload {
        kf.frame.sheets[0].css = format!("body {{ background: url(dcast://a/{h_a1}); }}");
    }
    archive.doc.audio.push(AudioTrack {
        id: "t1".into(),
        asset: h_b.clone(),
        start_ms: 0,
        offset_ms: None,
        dur_ms: None,
        rate: None,
        gain: Some(1.0),
        kind: AudioKind::Narration,
        extra: Default::default(),
    });
    archive.doc.events.push(DcastEvent::new(
        100,
        EventPayload::Log(LogEvent {
            lvl: LogLevel::Info,
            text: "booted".into(),
            extra: Default::default(),
        }),
    ));
    archive.sanitize();

    // Also include all 13 event variants to verify tuple serialization/deserialization.
    let all_extra = vec![
        DcastEvent::new(
            200,
            EventPayload::Mut(MutEvent {
                size: Vec::new(),
                anim: Vec::new(),
                tr: Vec::new(),
                vstyle: Vec::new(),
                fonts: None,
                frame_fonts: vec![],
                webfonts: None,
                epoch: 0,
                add: vec![MutAdd {
                    p: 3,
                    prev: Some(12),
                    n: DomNode::Text {
                        id: 20,
                        text: "added".into(),
                    },
                    extra: Default::default(),
                }],
                rem: vec![],
                txt: vec![(5, "Updated Welcome".into())],
                attr: vec![(8, "disabled".into(), Some("true".into()))],
                top: Some(vec![TopLayerState {
                    id: 99,
                    kind: TopLayerKind::DialogModal,
                    extra: Default::default(),
                }]),
                extra: Default::default(),
            }),
        ),
        DcastEvent::new(
            300,
            EventPayload::Css(CssEvent {
                epoch: 0,
                op: CssOp::Insert,
                sheet_id: Some(1),
                css: None,
                idx: Some(1),
                rule: Some(".btn { font-weight: 600; }".into()),
                owner_id: None,
                sheet_ids: None,
                extra: Default::default(),
            }),
        ),
        DcastEvent::new(
            400,
            EventPayload::Inp(InpEvent {
                epoch: 0,
                id: 7,
                val: Some("alice@example.com".into()),
                chk: None,
                sel: None,
                extra: Default::default(),
            }),
        ),
        DcastEvent::new(
            500,
            EventPayload::Scr(ScrEvent {
                epoch: 0,
                id: 0,
                x: 0.0,
                y: 250.5,
                extra: Default::default(),
            }),
        ),
        DcastEvent::new(
            600,
            EventPayload::Ptr(PtrEvent {
                epoch: 0,
                k: PtrKind::Click,
                x: 120.0,
                y: 44.0,
                id: Some(8),
                sel: Some("#save-btn".into()),
                label: Some("Save".into()),
                hover: Some(vec![8]),
                focus: Some(8),
                tx: None,
                ty: None,
                loc: None,
                fv: None,
                extra: Default::default(),
            }),
        ),
        DcastEvent::new(
            700,
            EventPayload::Sel(SelEvent {
                epoch: 0,
                a_id: 5,
                a_off: 0,
                f_id: 5,
                f_off: 7,
                extra: Default::default(),
            }),
        ),
        DcastEvent::new(
            800,
            EventPayload::Vp(VpEvent {
                w: 1024,
                h: 768,
                dpr: 1.0,
                extra: Default::default(),
            }),
        ),
        DcastEvent::new(
            900,
            EventPayload::Can(CanEvent {
                epoch: 0,
                id: 30,
                asset: h_a1.clone(),
                w: 300,
                h: 150,
                extra: Default::default(),
            }),
        ),
        DcastEvent::new(
            1000,
            EventPayload::Nav(NavEvent {
                epoch: 0,
                url: "https://app.example.com/dashboard".into(),
                title: "Dashboard".into(),
                kind: NavKind::Spa,
                extra: Default::default(),
            }),
        ),
        DcastEvent::new(
            1100,
            EventPayload::Net(NetEvent {
                method: "POST".into(),
                url: "https://app.example.com/api/save".into(),
                status: 500,
                dur_ms: 142,
                req_bytes: Some(42),
                res_bytes: Some(128),
                req_body: None,
                res_body: Some("Internal Error".into()),
                extra: Default::default(),
            }),
        ),
        DcastEvent::new(
            1200,
            EventPayload::Mark(MarkEvent {
                name: "saved".into(),
                label: Some("Form saved".into()),
                id: Some(8),
                sel: Some("#save-btn".into()),
                data: Some(serde_json::json!({ "ok": false })),
                extra: Default::default(),
            }),
        ),
    ];
    archive.doc.events.extend(all_extra);
    archive.rebuild_asset_offsets().unwrap();
    let _ = &mut doc;

    let bytes = archive.encode().expect("encode");
    assert_eq!(&bytes[0..8], MAGIC);
    let meta_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let flags = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
    assert_eq!(flags & FLAG_HAS_AUDIO, FLAG_HAS_AUDIO);
    assert_eq!(flags & FLAG_HAS_TRACE, FLAG_HAS_TRACE);
    assert_eq!(flags & FLAG_SANITIZED, FLAG_SANITIZED);
    // RFC 1952 gzip header magic bytes.
    assert_eq!(&bytes[16..18], &[0x1f, 0x8b]);
    // The pack holds the images as they are and each distinct stylesheet text once, gzipped
    // (text/css assets). `len` is of the stored bytes.
    let stored: serde_json::Value = {
        use std::io::Read;
        let mut j = String::new();
        flate2::read::GzDecoder::new(&bytes[16..16 + meta_len]).read_to_string(&mut j).unwrap();
        serde_json::from_str(&j).unwrap()
    };
    let table = stored["assets"].as_object().unwrap();
    let pack_len: u64 = table.values().map(|e| e["len"].as_u64().unwrap()).sum();
    assert_eq!(bytes.len() as u64, 16 + meta_len as u64 + pack_len);
    assert!(table.values().any(|e| e["mime"] == "text/css"));
    for e in table.values() {
        let text = e["mime"].as_str().unwrap().starts_with("text/");
        assert_eq!(e.get("enc").and_then(|v| v.as_str()), text.then_some("gzip"), "{e}");
    }
    assert_eq!(table[&h_a1]["len"].as_u64().unwrap(), img_a.len() as u64, "images stay identity");
    let decoded = DcastArchive::decode(&bytes).expect("decode");
    assert_eq!(decoded.doc.events.len(), archive.doc.events.len());
    assert_eq!(decoded.assets.get(&h_a1).unwrap(), &img_a);
    assert_eq!(decoded.assets.get(&h_b).unwrap(), &img_b);
    assert!(decoded.is_sanitized());

    // Zero-copy raw slice check against asset pack.
    let asset_pack = &bytes[16 + meta_len..];
    let e_a = &decoded.doc.assets[&h_a1];
    assert_eq!(
        &asset_pack[e_a.off as usize..(e_a.off + e_a.len) as usize],
        img_a.as_slice()
    );
    let e_b = &decoded.doc.assets[&h_b];
    assert_eq!(
        &asset_pack[e_b.off as usize..(e_b.off + e_b.len) as usize],
        img_b.as_slice()
    );

    // Check invariants pass (external <a href="https://docs.example.com"> is explicitly allowed).
    let violations = verify_invariants(&decoded);
    assert!(
        violations.is_empty(),
        "expected 0 invariant violations, got: {violations:?}"
    );
}

#[test]
fn xss_torture_test_sanitizer_and_verifier() {
    let poisoned = DomNode::Element {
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
                    children: vec![
                        DomNode::Element {
                            id: 3,
                            tag: "meta".into(),
                            attrs: BTreeMap::from([
                                ("http-equiv".into(), "Refresh".into()),
                                ("content".into(), "0;url=https://evil.example".into()),
                            ]),
                            children: vec![],
                            ns: None,
                        },
                        DomNode::Element {
                            id: 4,
                            tag: "meta".into(),
                            attrs: BTreeMap::from([
                                ("http-equiv".into(), "Content-Security-Policy".into()),
                                ("content".into(), "default-src *".into()),
                            ]),
                            children: vec![],
                            ns: None,
                        },
                        DomNode::Element {
                            id: 5,
                            tag: "base".into(),
                            attrs: BTreeMap::from([("href".into(), "https://evil.example/".into())]),
                            children: vec![],
                            ns: None,
                        },
                    ],
                    ns: None,
                },
                DomNode::Element {
                    id: 6,
                    tag: "body".into(),
                    attrs: BTreeMap::from([("onload".into(), "alert(1)".into())]),
                    children: vec![
                        DomNode::Element {
                            id: 7,
                            tag: "script".into(),
                            attrs: BTreeMap::new(),
                            children: vec![DomNode::Text {
                                id: 8,
                                text: "alert('xss')".into(),
                            }],
                            ns: None,
                        },
                        DomNode::Element {
                            id: 9,
                            tag: "img".into(),
                            attrs: BTreeMap::from([
                                ("src".into(), "data:text/html,<script>alert(1)</script>".into()),
                                ("onerror".into(), "alert(2)".into()),
                            ]),
                            children: vec![],
                            ns: None,
                        },
                        DomNode::Element {
                            id: 10,
                            tag: "a".into(),
                            attrs: BTreeMap::from([(
                                "href".into(),
                                "  JaVa\tScRiPt:alert(3)".into(),
                            )]),
                            children: vec![DomNode::Text {
                                id: 11,
                                text: "click".into(),
                            }],
                            ns: None,
                        },
                        DomNode::Element {
                            id: 12,
                            tag: "svg".into(),
                            attrs: BTreeMap::from([("onload".into(), "alert(4)".into())]),
                            children: vec![DomNode::Element {
                                id: 13,
                                tag: "use".into(),
                                attrs: BTreeMap::from([(
                                    "xlink:href".into(),
                                    "vbscript:msgbox(1)".into(),
                                )]),
                                children: vec![],
                                ns: Some(Namespace::Svg),
                            }],
                            ns: Some(Namespace::Svg),
                        },
                        DomNode::Element {
                            id: 14,
                            tag: "iframe".into(),
                            attrs: BTreeMap::from([
                                ("srcdoc".into(), "<script>alert(5)</script>".into()),
                                (
                                    "style".into(),
                                    "background: url(javascript:alert(6))".into(),
                                ),
                            ]),
                            children: vec![],
                            ns: None,
                        },
                        DomNode::Element {
                            id: 15,
                            tag: "object".into(),
                            attrs: BTreeMap::from([("data".into(), "evil.swf".into())]),
                            children: vec![],
                            ns: None,
                        },
                        DomNode::Element {
                            id: 16,
                            tag: "embed".into(),
                            attrs: BTreeMap::new(),
                            children: vec![],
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

    let doc = make_base_doc(
        poisoned,
        vec![StyleSheetRecord {
            id: 1,
            css: "body { background-image: url('javascript:alert(7)'); }".into(),
            media: None,
            disabled: None,
            adopted: None,
            extra: Default::default(),
        }],
    );

    let mut archive = DcastArchive::new(doc);
    let before = verify_invariants(&archive);
    assert!(
        before.len() >= 8,
        "verifier should catch all poisoned vectors, got: {before:?}"
    );

    let stats = archive.sanitize();
    assert!(stats.dropped_elements >= 5);
    assert!(stats.stripped_attrs >= 4);
    assert!(stats.neutralized_uris >= 3);
    assert!(stats.neutralized_css_urls >= 2);
    assert!(archive.is_sanitized());

    let after = verify_invariants(&archive);
    assert!(
        after.is_empty(),
        "expected 0 violations after sanitize, got: {after:?}"
    );
}

#[test]
fn virtual_dom_reconstruct_diff_search_playwright() {
    let mut doc = make_base_doc(simple_tree(), vec![]);
    doc.events.push(DcastEvent::new(
        500,
        EventPayload::Inp(InpEvent {
            epoch: 0,
            id: 7,
            val: Some("a".into()),
            chk: None,
            sel: None,
            extra: Default::default(),
        }),
    ));
    doc.events.push(DcastEvent::new(
        600,
        EventPayload::Inp(InpEvent {
            epoch: 0,
            id: 7,
            val: Some("alice@acme.dev".into()),
            chk: None,
            sel: None,
            extra: Default::default(),
        }),
    ));
    doc.events.push(DcastEvent::new(
        1000,
        EventPayload::Ptr(PtrEvent {
            epoch: 0,
            k: PtrKind::Click,
            x: 100.0,
            y: 200.0,
            id: Some(8),
            sel: Some("#save-btn".into()),
            label: Some("Save".into()),
            hover: None,
            focus: Some(8),
            tx: None,
            ty: None,
            loc: None,
            fv: None,
            extra: Default::default(),
        }),
    ));
    doc.events.push(DcastEvent::new(
        1200,
        EventPayload::Net(NetEvent {
            method: "POST".into(),
            url: "/api/save".into(),
            status: 500,
            dur_ms: 88,
            req_bytes: None,
            res_bytes: None,
            req_body: None,
            res_body: None,
            extra: Default::default(),
        }),
    ));
    doc.events.push(DcastEvent::new(
        1300,
        EventPayload::Log(LogEvent {
            lvl: LogLevel::Error,
            text: "Boom!".into(),
            extra: Default::default(),
        }),
    ));
    doc.events.push(DcastEvent::new(
        1500,
        EventPayload::Mut(MutEvent {
            size: Vec::new(),
            anim: Vec::new(),
            tr: Vec::new(),
            vstyle: Vec::new(),
            fonts: None,
            frame_fonts: vec![],
            webfonts: None,
            epoch: 0,
            add: vec![MutAdd {
                p: 3,
                prev: Some(12),
                n: DomNode::Element {
                    id: 50,
                    tag: "p".into(),
                    attrs: BTreeMap::from([("role".into(), "alert".into())]),
                    children: vec![DomNode::Text {
                        id: 51,
                        text: "500 Internal Server Error".into(),
                    }],
                    ns: None,
                },
                extra: Default::default(),
            }],
            rem: vec![],
            txt: vec![(5, "Acme Error".into())],
            attr: vec![],
            top: None,
            extra: Default::default(),
        }),
    ));
    doc.events.push(DcastEvent::new(
        1600,
        EventPayload::Nav(NavEvent {
            epoch: 0,
            url: "https://app.example.com/error".into(),
            title: "Error".into(),
            kind: NavKind::Spa,
            extra: Default::default(),
        }),
    ));

    // Summary
    let summary = inspect_summary(&doc);
    assert_eq!(summary.clicks.len(), 1);
    assert_eq!(summary.console_errors.len(), 1);
    assert_eq!(summary.failed_network.len(), 1);
    assert!(format_summary(&summary).contains("500"));

    // Inspect at t=100 (initial) vs t=1700 (after error mutation)
    let early = inspect_at(&doc, 100, &InspectAtOpts::default()).unwrap();
    assert!(early.content.contains("Welcome to Acme"));
    assert!(early.content.contains("button \"Save\" [node=n8]"));

    let late = inspect_at(
        &doc,
        1700,
        &InspectAtOpts {
            selector: Some("[role=alert]".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(late.content.contains("Internal Server Error"));

    // Raw HTML + around
    let raw = inspect_at(
        &doc,
        1700,
        &InspectAtOpts {
            around: Some(8),
            raw_html: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(raw.content.contains("<button"));

    // Diff
    let diff = inspect_diff(&doc, 100, 1700).unwrap();
    assert_eq!(diff.url_after, "https://app.example.com/error");
    assert!(!diff.dom_added.is_empty());
    assert_eq!(diff.input_changes.len(), 1);
    assert_eq!(diff.network_calls.len(), 1);

    // Search
    let hits = search_timeline(&doc, "internal server");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].t_ms, 1500);
    assert_eq!(hits[0].node_id, 51);

    // Playwright test gen coalesces the two input fills into one
    let pw = generate_playwright_test(&doc);
    assert!(pw.contains("page.goto('https://app.example.com/login')"));
    assert!(pw.contains("fill('alice@acme.dev')"));
    assert!(!pw.contains("fill('a')"));
    assert!(pw.contains("locator('#save-btn').click()"));
    assert!(pw.contains("toHaveURL('https://app.example.com/error')"));
}

#[test]
fn verifier_catches_external_subresources_and_non_monotonic_events() {
    let tree = DomNode::Element {
        id: 0,
        tag: "#doc".into(),
        attrs: BTreeMap::new(),
        children: vec![DomNode::Element {
            id: 1,
            tag: "img".into(),
            attrs: BTreeMap::from([("src".into(), "https://cdn.example.com/photo.png".into())]),
            children: vec![],
            ns: None,
        }],
        ns: None,
    };
    let mut doc = make_base_doc(
        tree,
        vec![StyleSheetRecord {
            id: 1,
            css: "@font-face { src: url(https://fonts.example.com/f.woff2); }".into(),
            media: None,
            disabled: None,
            adopted: None,
            extra: Default::default(),
        }],
    );
    doc.events.push(DcastEvent::new(
        500,
        EventPayload::Mark(MarkEvent {
            name: "late".into(),
            label: None,
            id: None,
            sel: None,
            data: None,
            extra: Default::default(),
        }),
    ));
    doc.events.push(DcastEvent::new(
        200,
        EventPayload::Mark(MarkEvent {
            name: "out-of-order".into(),
            label: None,
            id: None,
            sel: None,
            data: None,
            extra: Default::default(),
        }),
    ));
    let archive = DcastArchive::new(doc);
    let violations = verify_invariants(&archive);
    let codes: Vec<&str> = violations.iter().map(|v| v.code.as_str()).collect();
    assert!(codes.contains(&"EXTERNAL_SUBRESOURCE_URL"));
    assert!(codes.contains(&"EXTERNAL_CSS_URL"));
    assert!(codes.contains(&"NON_MONOTONIC_TIMESTAMP"));
}

#[test]
fn selector_matching_edge_cases() {
    let mut doc = make_base_doc(simple_tree(), vec![]);
    let dom = reconstruct_at(&doc, 0).unwrap();
    assert_eq!(dom.query_selector_all("form input#email").unwrap(), vec![7]);
    assert_eq!(dom.query_selector_all("form > button.btn.primary").unwrap(), vec![8]);
    assert_eq!(dom.query_selector_all("[placeholder^='Email'], #save-btn").unwrap(), vec![7, 8]);
    assert_eq!(dom.query_selector_all("[class*='prim']").unwrap(), vec![8]);
    assert!(dom.query_selector_all("[").is_err());

    // Roundtrip to FrameSnapshot preserves structure cleanly.
    let snap = dom.to_frame_snapshot();
    assert_eq!(snap.url, "https://app.example.com/login");
    if let EventPayload::Kf(kf) = &doc.events[0].payload {
        assert_eq!(snap.tree, kf.frame.tree);
    }
    let _ = &mut doc;
}

#[test]
fn ptr_element_offsets_are_optional_and_round_trip() {
    use domcast_format::{DcastEvent, EventPayload};
    let old: DcastEvent = serde_json::from_str(r#"[10,"ptr",{"epoch":0,"k":"c","x":5,"y":6,"id":7}]"#).unwrap();
    let EventPayload::Ptr(p) = &old.payload else { panic!("ptr") };
    assert_eq!((p.id, p.tx, p.ty), (Some(7), None, None));
    assert!(!serde_json::to_string(&old).unwrap().contains("tx"), "absent fields stay absent");

    let new: DcastEvent = serde_json::from_str(r#"[10,"ptr",{"epoch":0,"k":"c","x":5,"y":6,"id":7,"tx":0.25,"ty":1}]"#).unwrap();
    let EventPayload::Ptr(p) = &new.payload else { panic!("ptr") };
    assert_eq!((p.tx, p.ty), (Some(0.25), Some(1.0)));
    let again: DcastEvent = serde_json::from_str(&serde_json::to_string(&new).unwrap()).unwrap();
    assert_eq!(again, new);
}

/// `inspect --diff` text is for people and agents: input changes read as values, never as
/// Rust debug output.
#[test]
fn diff_text_formats_input_changes_without_debug_output() {
    let d = TimelineDiff {
        t1_ms: 0,
        t2_ms: 1500,
        url_before: "https://a.test/".into(),
        url_after: "https://a.test/".into(),
        title_before: "A".into(),
        title_after: "A".into(),
        dom_removed: Vec::new(),
        dom_added: Vec::new(),
        input_changes: vec![
            InputDiff {
                node_id: 7,
                before: None,
                after: Some(InputState { id: 7, val: Some("say \"hi\"".into()), chk: None, sel: None, extra: Default::default() }),
            },
            InputDiff {
                node_id: 8,
                before: Some(InputState { id: 8, val: None, chk: Some(false), sel: None, extra: Default::default() }),
                after: Some(InputState { id: 8, val: None, chk: Some(true), sel: None, extra: Default::default() }),
            },
            InputDiff {
                node_id: 9,
                before: Some(InputState { id: 9, val: None, chk: None, sel: Some(0), extra: Default::default() }),
                after: Some(InputState { id: 9, val: None, chk: None, sel: Some(2), extra: Default::default() }),
            },
        ],
        network_calls: Vec::new(),
    };
    let text = format_diff(&d);
    for debug in ["Some(", "None", "InputState", "{ id"] {
        assert!(!text.contains(debug), "{debug} in:\n{text}");
    }
    assert!(text.contains("input [n7]: (none) -> \"say \\\"hi\\\"\""), "{text}");
    assert!(text.contains("input [n8]: unchecked -> checked"), "{text}");
    assert!(text.contains("input [n9]: option #0 -> option #2"), "{text}");
}

/// One `mark` is one marker: the summary takes markers from `mark` events (the record), not
/// from both the events and the `meta.markers` index of them.
#[test]
fn one_mark_is_one_marker() {
    let mut doc = make_base_doc(simple_tree(), vec![]);
    doc.meta.markers = vec![MarkerEntry { t: 100, name: "step".into(), label: Some("Step 1".into()), target_id: None, data: None, extra: Default::default() }];
    doc.events.push(DcastEvent::new(
        100,
        EventPayload::Mark(MarkEvent { name: "step".into(), label: Some("Step 1".into()), id: None, sel: None, data: None, extra: Default::default() }),
    ));
    let s = inspect_summary(&doc);
    assert_eq!(s.markers.len(), 1, "{:?}", s.markers);
    // Writing rebuilds the index from the events: it can never disagree with them.
    doc.meta.markers.push(MarkerEntry { t: 999, name: "stale".into(), label: None, target_id: None, data: None, extra: Default::default() });
    let back = DcastArchive::decode(&DcastArchive::new(doc.clone()).encode().unwrap()).unwrap();
    assert_eq!(back.doc.meta.markers, back.doc.markers());
    assert_eq!(back.doc.meta.markers.len(), 1);
    // An index-only file (no mark events) is upgraded to mark events when read.
    doc.events.pop();
    doc.meta.markers.truncate(1);
    let mut legacy = doc.clone();
    legacy.upgrade_index_only_markers();
    assert_eq!(inspect_summary(&legacy).markers.len(), 1);
}

/// REVIEW-W25 M8: a 408 KB file whose JSON inflates to 400 MB of whitespace must fail cleanly,
/// before inflating, and a gzip trailer that under-declares the size must stop inflation.
#[test]
fn gzip_bomb_is_rejected_before_inflating() {
    let bomb = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/bomb.dcast")).unwrap();
    assert_eq!(bomb.len(), 408_155);
    let t = std::time::Instant::now();
    match DcastArchive::decode(&bomb) {
        Err(DcastError::InflateLimit { declared, limit }) => {
            assert_eq!(declared, 419_431_238);
            assert_eq!(limit, 64 * 408_139);
        }
        other => panic!("bomb must hit the inflate limit, got {:?}", other.map(|_| ())),
    }
    assert!(t.elapsed().as_millis() < 500, "rejected without inflating ({:?})", t.elapsed());

    // A normal file decodes; with an explicit cap below its size it fails.
    let archive = DcastArchive::new(make_base_doc(simple_tree(), vec![]));
    let mut bytes = archive.encode().unwrap();
    assert!(DcastArchive::decode(&bytes).is_ok());
    assert!(matches!(DcastArchive::decode_with_limit(&bytes, 10), Err(DcastError::InflateLimit { .. })));

    // A trailer that claims fewer bytes than the stream produces: inflation stops at the claim.
    let meta_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    bytes[16 + meta_len - 4..16 + meta_len].copy_from_slice(&20u32.to_le_bytes());
    assert!(matches!(DcastArchive::decode(&bytes), Err(DcastError::InflateLimit { declared: 21, limit: 20 })));
}

/// M17: the verifier sees every CSS URL token, not only `url(...)`.
#[test]
fn verifier_flags_unpacked_urls_in_image_set_import_and_src() {
    for css in [
        r#".a { background-image: image-set("http://localhost:8002/imageset.png" 1x) }"#,
        r#"@import "https://cdn.example.com/x.css";"#,
        r#"@font-face { font-family: F; src: src("/fonts/f.woff2") }"#,
        r#".b { background: -webkit-image-set('/rel.png' 1x) }"#,
    ] {
        let doc = make_base_doc(simple_tree(), vec![StyleSheetRecord { id: 1, css: css.into(), media: None, disabled: None, adopted: None, extra: Default::default() }]);
        let archive = DcastArchive { flags: FLAG_SANITIZED, doc, assets: Default::default(), sheet_asset_extra: Default::default() };
        let v = verify_invariants(&archive);
        assert!(v.iter().any(|v| v.code == "EXTERNAL_CSS_URL"), "{css}: {v:?}");
    }
}

#[test]
fn tile_and_media_events_round_trip_and_verify() {
    let tile = r#"[40,"tile",{"epoch":0,"id":7,"w":960,"h":600,"box":[480.0,300.0],"a":"0011223344556677","key":true,"codec":"vp09.00.21.08.01.06.06.06.00"}]"#;
    let delta = r#"[73,"tile",{"epoch":0,"id":7,"w":960,"h":600,"a":"8899aabbccddeeff"}]"#;
    let drm = r#"[80,"tile",{"epoch":0,"id":9,"w":640,"h":360,"key":true,"drm":true}]"#;
    let media = r#"[90,"media",{"epoch":0,"id":11,"k":"pause","ct":2.5,"p":true,"r":1.0,"muted":true}]"#;
    for json in [tile, delta, drm, media] {
        let ev: DcastEvent = serde_json::from_str(json).unwrap();
        assert_eq!(serde_json::to_string(&ev).unwrap(), json, "byte-identical round trip");
    }
    let ev: DcastEvent = serde_json::from_str(tile).unwrap();
    let EventPayload::Tile(t) = &ev.payload else { panic!() };
    assert_eq!((t.key, t.css_box, t.codec.as_deref()), (true, Some([480.0, 300.0]), Some("vp09.00.21.08.01.06.06.06.00")));
    // `r` defaults to 1 when omitted.
    let ev: DcastEvent = serde_json::from_str(r#"[0,"media",{"epoch":0,"id":1,"k":"time","ct":0,"p":false}]"#).unwrap();
    let EventPayload::Media(m) = &ev.payload else { panic!() };
    assert_eq!((m.k, m.r), (MediaKind::Time, 1.0));

    // A tile pointing at a missing asset is a structural violation.
    let mut doc = make_base_doc(simple_tree(), Vec::new());
    doc.events.push(serde_json::from_str(delta).unwrap());
    let v = verify_invariants(&DcastArchive::new(doc));
    assert!(v.iter().any(|x| x.code == "DANGLING_TILE_ASSET"), "{v:?}");
}

/// One decoder reads every event type: a real tiles recording (canvas 2D at DPR 2, recorded by
/// the merged engine) decodes, verifies, and re-encodes to the same document.
#[test]
fn a_recorded_tiles_file_decodes_verifies_and_round_trips() {
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/canvas2d-tiles.dcast")).unwrap();
    let a = DcastArchive::decode(&bytes).unwrap();
    let tiles: Vec<&TileEvent> = a.doc.events.iter().filter_map(|e| match &e.payload { EventPayload::Tile(t) => Some(t), _ => None }).collect();
    assert!(tiles.len() > 10 && tiles[0].key && tiles[0].codec.as_deref().is_some_and(|c| c.starts_with("vp09.")));
    assert!(tiles.iter().all(|t| t.a.as_ref().is_some_and(|k| a.doc.assets[k].mime == "video/x-dcast-tile")));
    assert!(verify_invariants(&a).is_empty(), "{:?}", verify_invariants(&a));
    let again = DcastArchive::decode(&a.encode().unwrap()).unwrap();
    assert_eq!(serde_json::to_value(&again.doc).unwrap(), serde_json::to_value(&a.doc).unwrap());
}

/// A replay runs no page behaviour: `autofocus` is stripped like event handlers (focus itself
/// is recorded state).
#[test]
fn sanitizer_strips_autofocus() {
    assert!(is_forbidden_attr("input", "autofocus"));
    assert!(is_forbidden_attr("input", "AutoFocus"));
    assert!(!is_forbidden_attr("input", "placeholder"));
}

/// Search covers text, never binary bytes: base64 `data:` payloads (inline fonts in CSS, images
/// in attributes) are not searched; CSS text and attributes are.
#[test]
fn search_ignores_binary_data_url_payloads() {
    let tree = DomNode::Element {
        id: 1,
        tag: "#doc".into(),
        attrs: BTreeMap::new(),
        children: vec![DomNode::Element {
            id: 2,
            tag: "html".into(),
            attrs: BTreeMap::new(),
            children: vec![
                DomNode::Element {
                    id: 3,
                    tag: "style".into(),
                    attrs: BTreeMap::new(),
                    children: vec![DomNode::Text {
                        id: 2_000_000_001,
                        text: "@font-face{src:url(data:font/woff2;base64,d09GMgABAAAAAQXyzzyQ)} .pricing-card{color:red}".into(),
                    }],
                    ns: None,
                },
                DomNode::Element {
                    id: 4,
                    tag: "img".into(),
                    attrs: [("src".to_string(), "data:image/png;base64,iVBORw0KGgoXyzzyQ".to_string())].into_iter().collect(),
                    children: vec![],
                    ns: None,
                },
            ],
            ns: None,
        }],
        ns: None,
    };
    let doc = make_base_doc(tree, vec![]);
    assert!(search_timeline(&doc, "xyzzy").is_empty(), "{:?}", search_timeline(&doc, "xyzzy"));
    assert_eq!(search_timeline(&doc, "pricing-card").len(), 1);
}

/// Focus is state: at t it is the last focus or blur at or before t in that document, whether a
/// keyframe re-states it or not; `focus: 0` (the document) is a blur; a navigation drops it.
#[test]
fn focus_at_t_is_the_last_focus_or_blur_in_its_document() {
    let mut doc = make_base_doc(simple_tree(), vec![]);
    let kf = doc.events[0].payload.clone();
    let EventPayload::Kf(mut kf1) = kf.clone() else { unreachable!() };
    kf1.epoch = 1;
    let ptr = |epoch: u32, focus: Option<u32>| {
        EventPayload::Ptr(PtrEvent {
            epoch,
            k: PtrKind::Move,
            x: 1.0,
            y: 1.0,
            id: None,
            sel: None,
            label: None,
            hover: None,
            focus,
            tx: None,
            ty: None,
            loc: None,
            fv: focus.filter(|f| *f != 0).map(|_| true),
            extra: Default::default(),
        })
    };
    for (t, p) in [
        (100, ptr(0, Some(10))),
        (200, ptr(0, None)),
        (500, kf),
        (700, ptr(0, Some(11))),
        (900, ptr(0, Some(0))),
        (1000, ptr(0, Some(10))),
        (1200, EventPayload::Kf(kf1)),
        (1300, ptr(1, None)),
    ] {
        doc.events.push(DcastEvent::new(t, p));
    }
    let focus = |t: u64| reconstruct_at(&doc, t).unwrap().cursor.and_then(|c| c.focus);
    let got: Vec<_> = [150, 300, 600, 800, 950, 1100, 1250, 1400].into_iter().map(focus).collect();
    assert_eq!(got, [Some(10), Some(10), Some(10), Some(11), None, Some(10), None, None]);
    // Applying every event in order (playback) agrees, across the navigation too.
    let EventPayload::Kf(k0) = &doc.events[0].payload else { unreachable!() };
    let mut dom = VirtualDom::from_frame(0, &k0.frame);
    for ev in &doc.events[1..] {
        dom.apply_event(ev);
        let t = ev.t;
        assert_eq!(dom.cursor.as_ref().and_then(|c| c.focus), focus(t), "at {t}");
    }
}

/// `verify` flags a document whose children stop being one element (plus doctype/comments):
/// events of a new document attributed to the old one (its `<head>` content added under the old
/// root before the new keyframe) made a replay's documentElement a `<meta>`/text.
#[test]
fn verify_flags_a_corrupted_document_element() {
    let root = match &make_base_doc(simple_tree(), Vec::new()).events[0].payload {
        EventPayload::Kf(k) => k.frame.tree.id(),
        _ => unreachable!(),
    };
    let clean = make_base_doc(simple_tree(), Vec::new());
    assert!(!verify_invariants(&DcastArchive::new(clean)).iter().any(|v| v.code == "BAD_DOCUMENT_ELEMENT"));
    let mut doc = make_base_doc(simple_tree(), Vec::new());
    doc.events.push(
        serde_json::from_str(&format!(
            r##"[500,"mut",{{"epoch":0,"add":[{{"p":{root},"prev":null,"n":[900,"meta",{{"charset":"utf-8"}}]}},{{"p":{root},"prev":900,"n":[901,"#t","x"]}}]}}]"##
        ))
        .unwrap(),
    );
    let v = verify_invariants(&DcastArchive::new(doc));
    assert!(v.iter().any(|x| x.code == "BAD_DOCUMENT_ELEMENT" && x.message.contains("<meta>")), "{v:?}");
    assert!(v.iter().any(|x| x.code == "BAD_DOCUMENT_ELEMENT" && x.message.contains("text")), "{v:?}");
}

/// `--to-playwright` writes what the user did, not the state the page changed: in the site's
/// todo recording (two items added, one label clicked, three filters), the re-rendered list's
/// checkboxes and the input the page clears after each add are not actions, and the label's
/// click on its checkbox is part of the label click.
#[test]
fn playwright_export_has_only_user_actions() {
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/todo-actions.dcast")).unwrap();
    let doc = domcast_format::DcastArchive::decode(&bytes).unwrap().doc;
    let pw = generate_playwright_test(&doc);
    let actions: Vec<&str> = pw.lines().map(str::trim).filter(|l| l.starts_with("await page.locator")).collect();
    assert_eq!(
        actions,
        [
            "await page.locator('#new').click();",
            "await page.locator('#new').fill('Ship the player');",
            "await page.locator('#add > button').click();",
            "await page.locator('#new').click();",
            "await page.locator('#new').fill('Ask a friend to review');",
            "await page.locator('#add > button').click();",
            "await page.locator('#list > li:nth-of-type(2) > label').click();",
            "await page.locator('main > div > footer > span:nth-of-type(2) > a:nth-of-type(2)').click();",
            "await page.locator('main > div > footer > span:nth-of-type(2) > a:nth-of-type(3)').click();",
            "await page.locator('main > div > footer > span:nth-of-type(2) > a:nth-of-type(1)').click();",
        ],
        "{pw}"
    );
}

/// `mut.frameFonts` restates the platform fonts of a nested frame, at any depth, by its `#f` node;
/// it is kept by an encode and decode, and its CSS is sanitized like every other.
#[test]
fn frame_fonts_reach_nested_frames() {
    let page = |fonts: &str, inner: &str| -> domcast_format::DcastDocument {
        let vp = serde_json::json!({ "w": 10, "h": 10, "dpr": 1 });
        let frame = |tree: serde_json::Value| serde_json::json!({ "url": "https://e.test/f", "title": "", "vp": vp, "scroll": [0, 0], "sheets": [], "tree": tree });
        let grand = frame(serde_json::json!([22, "#doc", {}, [[23, "html", {}, []]]]));
        let child = frame(serde_json::json!([12, "#doc", {}, [[13, "html", {}, [[20, "iframe", {}, [[21, "#f", grand]]]]]]]));
        let top = frame(serde_json::json!([1, "#doc", {}, [[2, "html", {}, [[10, "iframe", {}, [[11, "#f", child]]]]]]]));
        serde_json::from_value(serde_json::json!({
            "v": 1,
            "meta": { "createdAt": "2026-12-24T00:00:00Z", "generator": "t", "title": "t", "url": "https://e.test/", "viewport": vp, "colorScheme": "light", "durationMs": 100, "pages": [] },
            "events": [[0, "kf", { "epoch": 0, "frame": top }], [50, "mut", { "epoch": 0, "frameFonts": [[11, fonts], [21, inner], [99, "gone"]] }]],
        }))
        .unwrap()
    };
    let mut doc = page("a{x:y}", "b{background:url(javascript:alert(1))}");
    domcast_format::sanitize_document(&mut doc);
    let bytes = domcast_format::DcastArchive::new(doc).encode().unwrap();
    let doc = domcast_format::DcastArchive::decode(&bytes).unwrap().doc;
    let fonts = |t: u64| -> [Option<String>; 2] {
        let top = reconstruct_at(&doc, t).unwrap().to_frame_snapshot();
        let text = serde_json::to_value(&top.tree).unwrap();
        let child = &text[3][0][3][0][3][0][2];
        let grand = &child["tree"][3][0][3][0][3][0][2];
        [child, grand].map(|f| f.get("fonts").and_then(|f| f.as_str()).map(str::to_string))
    };
    assert_eq!(fonts(0), [None, None]);
    let [a, b] = fonts(60);
    assert_eq!(a.as_deref(), Some("a{x:y}"));
    assert!(b.as_ref().is_some_and(|b| b.starts_with("b{") && !b.contains("javascript")), "{b:?}");
}
