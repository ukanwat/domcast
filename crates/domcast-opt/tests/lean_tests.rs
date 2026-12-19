//! `opt` never makes a file bigger, never duplicates a keyframe, and packs `data:` URLs only
//! when that shrinks the file, with the same replayed state.

use domcast_format::*;
use domcast_opt::*;
use std::collections::BTreeMap;

fn el(id: u32, tag: &str, attrs: &[(&str, &str)], children: Vec<DomNode>) -> DomNode {
    let attrs = attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    DomNode::Element { id, tag: tag.into(), attrs, children, ns: None }
}

fn kf(t: u64, tree: DomNode) -> DcastEvent {
    let vp = Viewport { w: 800, h: 600, dpr: 1.0 };
    let frame = FrameSnapshot {
        url: "https://example.com/".into(),
        title: "t".into(),
        vp,
        color_scheme: None,
        scroll: [0.0, 0.0],
        sheets: vec![],
        adopted_sheets: vec![],
        tree,
        inputs: vec![],
        top_layer: vec![],
        scrollbar: None,
        scrollbars: None,
        opaque: vec![],
    };
    DcastEvent::new(t, EventPayload::Kf(KfEvent { epoch: 0, frame }))
}

fn txt(t: u64, id: u32, s: &str) -> DcastEvent {
    DcastEvent::new(t, EventPayload::Mut(MutEvent { epoch: 0, txt: vec![(id, s.into())], ..Default::default() }))
}

fn archive(events: Vec<DcastEvent>) -> DcastArchive {
    let duration_ms = events.last().map(|e| e.t).unwrap_or(0);
    DcastArchive::new(DcastDocument {
        v: 1,
        meta: DcastMeta {
            created_at: "2026-12-22T00:00:00Z".into(),
            generator: "test".into(),
            title: "t".into(),
            url: "https://example.com/".into(),
            viewport: Viewport { w: 800, h: 600, dpr: 1.0 },
            color_scheme: ColorScheme::Light,
            duration_ms,
            pages: vec![],
            markers: vec![],
        },
        assets: BTreeMap::new(),
        audio: vec![],
        events,
    })
}

fn page(img_src: &str, text: &str) -> DomNode {
    el(0, "#doc", &[], vec![el(1, "html", &[], vec![el(2, "body", &[], vec![
        el(3, "img", &[("src", img_src)], vec![]),
        el(4, "p", &[], vec![DomNode::Text { id: 5, text: text.into() }]),
    ])])])
}

/// The state at `t`, with every packed or `data:` subresource reduced to the hash of its
/// bytes, so a packed copy of a `data:` URL compares equal to it.
fn state(a: &DcastArchive, t: u64) -> String {
    let vd = reconstruct_at(&a.doc, t).unwrap();
    let mut ev = DcastEvent::new(t, EventPayload::Kf(KfEvent { epoch: vd.epoch, frame: vd.to_frame_snapshot() }));
    DataUrls::default().visit_event(&mut ev, &mut |u: &str| {
        decode_data_url(u).map(|(_, b)| DcastArchive::asset_url(&DcastArchive::asset_hash(&b)))
    });
    serde_json::to_string(&ev).unwrap()
}

fn png_data_url() -> String {
    use base64::Engine;
    let mut png = Vec::new();
    // Noise, so the PNG is ~40 KB: each inline copy is outside gzip's 32 KB window of the last.
    let mut seed = 0x2545_f491u32;
    let img = image::RgbaImage::from_fn(96, 96, |_, _| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let [a, b, c, _] = seed.to_le_bytes();
        image::Rgba([a, b, c, 255])
    });
    image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png))
}

#[test]
fn rebalance_never_duplicates_a_recorded_keyframe() {
    // Changes at 5000 ms are followed by the recorder's own keyframe at 5000 ms: the run since
    // the last keyframe reached 5 s exactly there, but that keyframe already resets it.
    let mut a = archive(vec![
        kf(0, page("", "a")),
        txt(2000, 5, "b"),
        txt(5000, 5, "c"),
        kf(5000, page("", "c")),
        txt(7000, 5, "d"),
    ]);
    let n = rebalance_keyframes(&mut a.doc, 5000).unwrap();
    assert_eq!(n, 0, "inserted a keyframe on top of the recorded one");
}

#[test]
fn opt_keeps_the_input_when_nothing_shrinks_it() {
    let a = archive(vec![kf(0, page("", "hello")), txt(1000, 5, "world")]);
    let input = a.encode().unwrap();
    let lean = optimize_no_bigger(&a, Some(&input), &OptimizeOpts::default()).unwrap();
    assert!(lean.kept_input);
    assert_eq!(lean.bytes, input, "kept byte for byte");
}

#[test]
fn opt_packs_a_data_url_repeated_across_keyframes_and_replays_the_same() {
    // The same image inline in every keyframe: gzip's 32 KB window can't see across them.
    let url = png_data_url();
    let mut events = vec![kf(0, page(&url, "t0"))];
    for i in 1..6u64 {
        events.push(txt(i * 5000 - 10, 5, &format!("t{i}")));
        events.push(kf(i * 5000, page(&url, &format!("t{i}"))));
    }
    let a = archive(events);
    let input = a.encode().unwrap();
    // WebP off: the packed bytes stay the URL's bytes, so states compare by hash.
    let opts = OptimizeOpts { transcode_webp: false, ..Default::default() };
    let lean = optimize_no_bigger(&a, Some(&input), &opts).unwrap();
    assert!(!lean.kept_input && lean.bytes.len() < input.len(), "{} -> {}", input.len(), lean.bytes.len());
    assert!(!lean.skipped.contains(&"data_urls"), "packing shrank this file: {:?}", lean.skipped);
    let out = DcastArchive::decode(&lean.bytes).unwrap();
    assert_eq!(out.doc.assets.len(), 1, "one asset for the repeated image");
    assert!(verify_invariants(&out).is_empty(), "{:?}", verify_invariants(&out));
    for t in [0, 2500, 9990, 15000, 25000] {
        assert_eq!(state(&a, t), state(&out, t), "state at {t} ms");
    }
}

#[test]
fn opt_leaves_a_data_url_inline_when_packing_does_not_shrink() {
    // One tiny inline SVG: an asset entry costs more than the bytes it moves.
    let url = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg'/%3E";
    let a = archive(vec![kf(0, page(url, "x")), txt(1000, 5, "y")]);
    let input = a.encode().unwrap();
    let lean = optimize_no_bigger(&a, Some(&input), &OptimizeOpts::default()).unwrap();
    assert!(lean.bytes.len() <= input.len());
    let out = DcastArchive::decode(&lean.bytes).unwrap();
    assert!(out.doc.assets.is_empty(), "packed a data: URL that made the file bigger");
    assert_eq!(state(&a, 1000), state(&out, 1000));
}

fn png(w: u32, h: u32, alpha: u8) -> Vec<u8> {
    let mut seed = 7u32;
    let img = image::RgbaImage::from_fn(w, h, |x, _| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        // Flat runs compress well in WebP; a little noise keeps it honest.
        image::Rgba([(x / 8 * 30) as u8, 90, (seed >> 30) as u8, alpha])
    });
    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
    out
}

#[test]
fn webp_only_where_the_browser_draws_the_same_pixels() {
    // Translucent pixels round differently through premultiplied alpha: kept as PNG.
    for (alpha, converted) in [(255u8, true), (128, false)] {
        let mut a = archive(vec![kf(0, page("", "x"))]);
        let h = a.add_asset(png(256, 64, alpha), "image/png", None);
        if let EventPayload::Kf(k) = &mut a.doc.events[0].payload {
            k.frame.tree = page(&DcastArchive::asset_url(&h), "x");
        }
        let (_, stats) = optimize(&a, &OptimizeOpts::default()).unwrap();
        assert_eq!(stats.webp_converted == 1, converted, "alpha {alpha}: {stats:?}");
    }
}

#[test]
fn prune_css_is_opt_in_and_drops_only_rules_nothing_matches() {
    let mut a = archive(vec![kf(0, page("", "x")), txt(100, 5, "y")]);
    if let EventPayload::Kf(k) = &mut a.doc.events[0].payload {
        k.frame.tree = el(0, "#doc", &[], vec![el(1, "html", &[], vec![
            el(2, "head", &[], vec![el(6, "style", &[], vec![DomNode::Text { id: 7, text: "p{x:1}.on{x:2}.off{x:3}#off{x:4}".into() }])]),
            el(3, "body", &[], vec![el(4, "p", &[("class", "on")], vec![DomNode::Text { id: 5, text: "x".into() }])]),
        ])]);
    }
    let (default, s0) = optimize(&a, &OptimizeOpts::default()).unwrap();
    assert_eq!(s0.css_rules_pruned, 0, "not part of the default (lossless for editing) path");
    let opts = OptimizeOpts { prune_unmatched_css: true, ..Default::default() };
    let (pruned, s1) = optimize(&a, &opts).unwrap();
    assert_eq!(s1.css_rules_pruned, 2);
    let css = |a: &DcastArchive| reconstruct_at(&a.doc, 100).unwrap().to_html(0, 64);
    assert!(css(&default).contains(".off{x:3}"));
    let html = css(&pruned);
    assert!(html.contains("p{x:1}.on{x:2}") && !html.contains(".off") && !html.contains("#off"), "{html}");
}
