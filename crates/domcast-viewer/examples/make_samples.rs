//! Writes sample recordings that exercise the WebKit-sensitive parts of the player:
//! cargo run -p domcast-viewer --example make_samples -- <out_dir> [font.ttf]
//!
//! - components.dcast: adopted stylesheets (document + shadow root), shadow DOM with a
//!   slot, a modal <dialog> opened at 1.5 s (top layer + ::backdrop)
//! - assets.dcast: an @font-face web font, a PNG <img>, a CSS background PNG and an
//!   SVG <img>, all from the asset pack
//! - css-timeline.dcast: CSS rule insert at 1 s / delete at 2 s, an adopted sheet
//!   replaced at 3 s, text and attribute mutations
//! - dashboard.dcast: a realistic app page (grid/flex, gradients, shadows, form
//!   inputs with values, sticky header, scrolled list)

use flate2::Compression;
use flate2::write::{GzEncoder, ZlibEncoder};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};

fn main() {
    let mut args = std::env::args().skip(1);
    let out = PathBuf::from(args.next().unwrap_or_else(|| "samples".into()));
    let font = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/System/Library/Fonts/Supplemental/Chalkduster.ttf"));
    std::fs::create_dir_all(&out).expect("create out dir");
    write(&out.join("components.dcast"), components(), vec![]);
    let (doc, assets) = assets_doc(&font);
    write(&out.join("assets.dcast"), doc, assets);
    write(&out.join("css-timeline.dcast"), css_timeline(), vec![]);
    write(&out.join("dashboard.dcast"), dashboard(), vec![]);
    println!("wrote 4 samples to {}", out.display());
}

/// Encode a `.dcast` v1 file (SCHEMA.md §1): header + gzip JSON + asset pack.
fn write(path: &Path, mut doc: Value, assets: Vec<Asset>) {
    let mut pack = Vec::new();
    let table = doc["assets"].as_object_mut().expect("assets table");
    for (hash, mime, bytes) in assets {
        table.insert(
            hash.into(),
            json!({"off": pack.len(), "len": bytes.len(), "mime": mime}),
        );
        pack.extend_from_slice(&bytes);
    }
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(serde_json::to_string(&doc).unwrap().as_bytes())
        .unwrap();
    let gz = gz.finish().unwrap();
    let mut out = b"DCAST\x01\x00\x00".to_vec();
    out.extend_from_slice(&(gz.len() as u32).to_le_bytes());
    out.extend_from_slice(&4u32.to_le_bytes()); // sanitized
    out.extend_from_slice(&gz);
    out.extend_from_slice(&pack);
    std::fs::write(path, out).expect("write sample");
}

fn doc(title: &str, w: u32, h: u32, duration: u64, scheme: &str, events: Vec<Value>) -> Value {
    json!({
        "v": 1,
        "meta": {
            "createdAt": "2026-12-21T00:00:00.000Z",
            "generator": "domcast-viewer/make_samples",
            "title": title,
            "url": "https://example.test/",
            "viewport": {"w": w, "h": h, "dpr": 2},
            "colorScheme": scheme,
            "durationMs": duration,
            "pages": [{"t": 0, "url": "https://example.test/", "title": title, "epoch": 0}]
        },
        "assets": {},
        "events": events
    })
}

fn kf(w: u32, h: u32, sheets: Value, adopted: Value, body: Value, extra: Value) -> Value {
    let mut frame = json!({
        "url": "https://example.test/",
        "title": "sample",
        "vp": {"w": w, "h": h, "dpr": 2},
        "colorScheme": "light",
        "scroll": [0, 0],
        "sheets": sheets,
        "adoptedSheets": adopted,
        "tree": [0, "#doc", {}, [
            [1, "#d", "html"],
            [2, "html", {"lang": "en"}, [[3, "head", {}, []], body]]
        ]]
    });
    if let (Some(f), Some(x)) = (frame.as_object_mut(), extra.as_object()) {
        for (k, v) in x {
            f.insert(k.clone(), v.clone());
        }
    }
    json!([0, "kf", {"epoch": 0, "frame": frame}])
}

const BASE_CSS: &str = "body{margin:0;font:15px/1.5 -apple-system,'Segoe UI',Helvetica,Arial,sans-serif;color:#1f2330;background:#f6f7fb}";

fn components() -> Value {
    let body = json!([4, "body", {}, [
        [5, "header", {"class": "top"}, [[6, "#t", "Components: adopted sheets, shadow DOM, dialog"]]],
        [7, "main", {}, [
            [10, "x-card", {"id": "card1"}, [
                [11, "#s", "open", [20], [
                    [12, "div", {"class": "card"}, [
                        [13, "h2", {}, [[14, "#t", "Shadow card"]]],
                        [15, "slot", {}, []],
                        [16, "span", {"class": "pill"}, [[17, "#t", "adopted in shadow"]]]
                    ]]
                ]],
                [18, "p", {}, [[19, "#t", "Slotted light-DOM paragraph."]]]
            ]],
            [30, "p", {"class": "adopted-doc"}, [[31, "#t", "Document-level adopted sheet makes this teal and bold."]]],
            [32, "button", {"class": "btn"}, [[33, "#t", "Open dialog"]]]
        ]]
    ]]);
    let sheets = json!([
        {"id": 1, "css": format!("{BASE_CSS} .top{{background:#1f2330;color:#fff;padding:14px 24px;font-weight:600}} main{{padding:24px;display:flex;flex-direction:column;gap:18px;align-items:flex-start}} .btn{{font:inherit;padding:8px 16px;border-radius:8px;border:1px solid #c7cbe0;background:#fff}} dialog{{border:0;border-radius:14px;padding:24px 28px;box-shadow:0 20px 60px rgba(0,0,0,.35);width:340px}} dialog::backdrop{{background:rgba(20,24,40,.55)}} dialog h3{{margin:0 0 8px}}")},
        {"id": 20, "css": ":host{display:block} .card{width:360px;padding:18px 20px;border-radius:12px;background:linear-gradient(135deg,#6d28d9,#db2777);color:#fff;box-shadow:0 8px 24px rgba(109,40,217,.35)} h2{margin:0 0 6px;font-size:20px} .pill{display:inline-block;margin-top:10px;padding:2px 10px;border-radius:999px;background:rgba(255,255,255,.25);font-size:12px} ::slotted(p){margin:0;font-style:italic}", "adopted": true},
        {"id": 21, "css": ".adopted-doc{color:rgb(13,148,136);font-weight:700}", "adopted": true}
    ]);
    let dialog = json!([40, "dialog", {"id": "dlg", "open": ""}, [
        [41, "h3", {}, [[42, "#t", "Modal dialog"]]],
        [43, "p", {}, [[44, "#t", "Rendered in the top layer with a ::backdrop."]]]
    ]]);
    doc(
        "Components sample",
        900,
        520,
        4000,
        "light",
        vec![
            kf(900, 520, sheets, json!([21]), body, json!({})),
            json!([1500, "mut", {"epoch": 0, "add": [{"p": 7, "prev": 32, "n": dialog}], "top": [{"id": 40, "kind": "dialog-modal"}]}]),
        ],
    )
}

/// (hash, mime, bytes) for the asset pack.
type Asset = (&'static str, &'static str, Vec<u8>);

fn assets_doc(font: &Path) -> (Value, Vec<Asset>) {
    let mut assets = vec![
        ("00000000000000a1", "image/png", png_gradient(240, 140)),
        ("00000000000000a2", "image/png", png_checker(64, 64)),
        ("00000000000000a3", "image/svg+xml", SVG.as_bytes().to_vec()),
    ];
    let font_css = match std::fs::read(font) {
        Ok(bytes) => {
            assets.push(("00000000000000f1", "font/ttf", bytes));
            "@font-face{font-family:DcastWebFont;src:url(dcast://a/00000000000000f1) format('truetype')} .webfont{font-family:DcastWebFont,monospace;font-size:34px;color:#7c2d12}"
        }
        Err(e) => {
            eprintln!(
                "no font at {} ({e}); assets.dcast has no web font",
                font.display()
            );
            ""
        }
    };
    let css = format!(
        "{BASE_CSS} {font_css} main{{padding:24px;display:grid;grid-template-columns:260px 1fr;gap:20px}} .bg{{height:140px;border-radius:12px;background:url(dcast://a/00000000000000a2) repeat;background-size:32px 32px;border:1px solid #ccc}} img{{display:block;border-radius:10px}} figcaption{{font-size:12px;color:#667}}"
    );
    let body = json!([4, "body", {}, [[5, "main", {}, [
        [6, "p", {"class": "webfont"}, [[7, "#t", "Web font from the pack"]]],
        [8, "p", {}, [[9, "#t", "↑ should be Chalkduster (DcastWebFont), not monospace."]]],
        [10, "figure", {}, [[11, "img", {"src": "dcast://a/00000000000000a1", "width": "240", "height": "140", "alt": "png"}, []], [12, "figcaption", {}, [[13, "#t", "PNG <img>"]]]]],
        [14, "figure", {}, [[15, "div", {"class": "bg"}, []], [16, "figcaption", {}, [[17, "#t", "CSS background PNG (checker)"]]]]],
        [18, "figure", {}, [[19, "img", {"src": "dcast://a/00000000000000a3", "width": "120", "height": "120", "alt": "svg"}, []], [20, "figcaption", {}, [[21, "#t", "SVG <img>"]]]]]
    ]]]]);
    let d = doc(
        "Assets sample",
        900,
        600,
        2000,
        "light",
        vec![kf(
            900,
            600,
            json!([{"id": 1, "css": css}]),
            json!([]),
            body,
            json!({}),
        )],
    );
    (d, assets)
}

fn css_timeline() -> Value {
    let body = json!([4, "body", {}, [[5, "main", {}, [
        [6, "h1", {"id": "t"}, [[7, "#t", "CSS over time"]]],
        [8, "button", {"id": "b"}, [[9, "#t", "Inserted rule turns me green (1–2 s)"]]],
        [10, "p", {"id": "status", "class": "s0"}, [[11, "#t", "phase 0"]]],
        [12, "div", {"class": "box"}, []]
    ]]]]);
    let sheets = json!([
        {"id": 1, "css": format!("{BASE_CSS} main{{padding:24px}} h1{{color:rgb(0,0,255)}} button{{font:inherit;padding:10px 16px;border-radius:8px;border:2px solid #333;background:#fff}} .s1{{color:#b45309}} .s2{{color:#be123c}}")},
        {"id": 3, "css": ".box{width:120px;height:60px;margin-top:16px;border-radius:8px;background:orange}", "adopted": true}
    ]);
    doc(
        "CSS timeline sample",
        800,
        400,
        4000,
        "light",
        vec![
            kf(800, 400, sheets, json!([3]), body, json!({})),
            json!([1000, "css", {"epoch": 0, "op": "insert", "sheetId": 1, "idx": 0, "rule": "button{background:rgb(0,128,0)!important;color:#fff!important}"}]),
            json!([1000, "mut", {"epoch": 0, "txt": [[11, "phase 1: rule inserted"]], "attr": [[10, "class", "s1"]]}]),
            json!([2000, "css", {"epoch": 0, "op": "delete", "sheetId": 1, "idx": 0}]),
            json!([2000, "mut", {"epoch": 0, "txt": [[11, "phase 2: rule deleted"]], "attr": [[10, "class", "s2"]]}]),
            json!([3000, "css", {"epoch": 0, "op": "replace", "sheetId": 3, "css": ".box{width:240px;height:60px;margin-top:16px;border-radius:30px;background:rebeccapurple}"}]),
            json!([3000, "mut", {"epoch": 0, "txt": [[11, "phase 3: adopted sheet replaced"]]}]),
        ],
    )
}

fn dashboard() -> Value {
    let mut rows = Vec::new();
    for i in 0..14u32 {
        let id = 200 + i * 4;
        rows.push(json!([id, "li", {"class": if i % 3 == 0 { "row warn" } else { "row" }}, [
            [id + 1, "span", {}, [[id + 2, "#t", format!("Deployment #{} — api-{}", 4810 + i, i % 4)]]],
            [id + 3, "#t", format!(" {} ms", 120 + i * 17)]
        ]]));
    }
    let body = json!([4, "body", {}, [
        [5, "header", {"class": "bar"}, [[6, "b", {}, [[7, "#t", "Acme Cloud"]]], [8, "input", {"type": "search", "placeholder": "Search…", "class": "q"}, []]]],
        [9, "div", {"class": "layout"}, [
            [10, "nav", {}, [[11, "a", {"href": "https://example.test/a", "class": "on"}, [[12, "#t", "Overview"]]], [13, "a", {"href": "https://example.test/b"}, [[14, "#t", "Deployments"]]], [15, "a", {"href": "https://example.test/c"}, [[16, "#t", "Settings"]]]]],
            [17, "section", {}, [
                [18, "div", {"class": "cards"}, [
                    [19, "div", {"class": "card c1"}, [[20, "small", {}, [[21, "#t", "Requests"]]], [22, "strong", {}, [[23, "#t", "1.28M"]]]]],
                    [24, "div", {"class": "card c2"}, [[25, "small", {}, [[26, "#t", "p95 latency"]]], [27, "strong", {}, [[28, "#t", "182 ms"]]]]],
                    [29, "div", {"class": "card c3"}, [[30, "small", {}, [[31, "#t", "Errors"]]], [32, "strong", {}, [[33, "#t", "0.04%"]]]]]
                ]],
                [34, "form", {"class": "f"}, [
                    [35, "label", {}, [[36, "#t", "Service name "], [37, "input", {"type": "text", "value": "checkout"}, []]]],
                    [38, "label", {}, [[39, "input", {"type": "checkbox"}, []], [40, "#t", " Canary"]]],
                    [41, "select", {}, [[42, "option", {}, [[43, "#t", "us-east-1"]]], [44, "option", {}, [[45, "#t", "eu-west-1"]]]]],
                    [46, "input", {"type": "password", "value": "••••"}, []],
                    [47, "progress", {"value": "62", "max": "100"}, []]
                ]],
                [48, "ul", {"class": "list", "id": "list"}, rows]
            ]]
        ]]
    ]]);
    let css = format!(
        "{BASE_CSS} .bar{{position:sticky;top:0;display:flex;align-items:center;justify-content:space-between;padding:10px 20px;background:rgba(255,255,255,.85);backdrop-filter:blur(8px);border-bottom:1px solid #e3e6ef}} .q{{width:220px;padding:6px 10px;border:1px solid #d5d9e6;border-radius:8px}} .layout{{display:grid;grid-template-columns:180px 1fr;min-height:560px}} nav{{display:flex;flex-direction:column;padding:16px 10px;gap:4px;border-right:1px solid #e3e6ef}} nav a{{color:#3b4256;text-decoration:none;padding:6px 10px;border-radius:6px}} nav a.on{{background:#e8ecff;color:#3730a3;font-weight:600}} section{{padding:18px 22px}} .cards{{display:grid;grid-template-columns:repeat(3,1fr);gap:14px}} .card{{padding:14px 16px;border-radius:12px;color:#fff;box-shadow:0 6px 18px rgba(0,0,0,.12)}} .card small{{display:block;opacity:.85}} .card strong{{font-size:24px}} .c1{{background:linear-gradient(135deg,#2563eb,#7c3aed)}} .c2{{background:linear-gradient(135deg,#059669,#10b981)}} .c3{{background:conic-gradient(from 90deg at 30% 30%,#f59e0b,#ef4444,#f59e0b)}} .f{{display:flex;flex-wrap:wrap;align-items:center;gap:12px;margin:16px 0;padding:12px;border:1px solid #e3e6ef;border-radius:10px;background:#fff}} .list{{list-style:none;margin:0;padding:0;height:180px;overflow:auto;border:1px solid #e3e6ef;border-radius:10px;background:#fff}} .row{{display:flex;justify-content:space-between;padding:8px 12px;border-bottom:1px solid #f0f1f6}} .row.warn{{background:#fff7ed}}"
    );
    doc(
        "Acme Cloud — Dashboard",
        1100,
        640,
        3000,
        "light",
        vec![
            kf(
                1100,
                640,
                json!([{"id": 1, "css": css}]),
                json!([]),
                body,
                json!({
                    "inputs": [{"id": 37, "val": "checkout-v2"}, {"id": 39, "chk": true}, {"id": 41, "sel": 1}]
                }),
            ),
            json!([800, "scr", {"epoch": 0, "id": 48, "x": 0, "y": 120}]),
            json!([1600, "inp", {"epoch": 0, "id": 8, "val": "latency"}]),
        ],
    )
}

const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#0ea5e9"/><stop offset="1" stop-color="#22c55e"/></linearGradient></defs><rect width="120" height="120" rx="24" fill="url(#g)"/><circle cx="60" cy="60" r="30" fill="#fff" fill-opacity=".85"/><path d="M48 44l28 16-28 16z" fill="#0f172a"/></svg>"##;

fn png_gradient(w: u32, h: u32) -> Vec<u8> {
    png(w, h, |x, y| {
        let r = (x * 255 / w) as u8;
        let g = (y * 255 / h) as u8;
        let b = if (x / 20 + y / 20) % 2 == 0 { 200 } else { 90 };
        [r, g, b]
    })
}

fn png_checker(w: u32, h: u32) -> Vec<u8> {
    png(w, h, |x, y| {
        if (x / 16 + y / 16) % 2 == 0 {
            [30, 64, 175]
        } else {
            [253, 224, 71]
        }
    })
}

/// Minimal truecolor PNG encoder (zlib via flate2, CRC via flate2::Crc).
fn png(w: u32, h: u32, px: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(((w * 3 + 1) * h) as usize);
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            raw.extend_from_slice(&px(x, y));
        }
    }
    let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
    z.write_all(&raw).unwrap();
    let idat = z.finish().unwrap();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [(&b"IHDR"[..], &ihdr[..]), (b"IDAT", &idat), (b"IEND", &[])] {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(data);
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&crc.sum().to_be_bytes());
    }
    out
}
