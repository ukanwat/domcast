//! A subset font draws exactly what the whole font draws: the same page in Chrome with one and
//! with the other, compared byte for byte (screenshots). Every face of macOS's Helvetica Neue,
//! Times and Menlo: their ligatures and alternates are Apple's `morx`, their kerning
//! `kern`/`kerx`.

use domcast_cdp::platform_fonts::platform_face;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const TTC: [(&str, u32); 3] = [("HelveticaNeue", 14), ("Times", 4), ("Menlo", 4)];
const TEXT: &str = "fi fl ffi ffl ff office affix flow AVATAR To Ty 1/2 0123 (a-b) \u{201c}q\u{201d}";
const STYLES: [&str; 6] = [
    "",
    "font-variant-ligatures:none",
    "font-variant-ligatures:discretionary-ligatures historical-ligatures",
    "font-feature-settings:\"frac\",\"onum\",\"ss01\",\"salt\",\"swsh\"",
    "font-variant-caps:small-caps",
    "font-variant-numeric:tabular-nums slashed-zero;font-kerning:none",
];

/// A page that draws TEXT in every font and style, with the fonts in `dir`.
fn page(dir: &Path, fonts: &[Vec<u8>]) {
    std::fs::create_dir_all(dir).unwrap();
    let mut html = String::from("<!doctype html><meta charset=utf-8><style>p{font-size:17px;line-height:20px;margin:0;white-space:nowrap}</style>");
    for (i, f) in fonts.iter().enumerate() {
        std::fs::write(dir.join(format!("{i}.ttf")), f).unwrap();
        html.push_str(&format!("<style>@font-face{{font-family:f{i};src:url({i}.ttf)}}</style>"));
        for s in STYLES {
            html.push_str(&format!("<p style='font-family:f{i},monospace;{s}'>{TEXT}</p>"));
        }
    }
    std::fs::write(dir.join("t.html"), html).unwrap();
}

fn shoot(chrome: &Path, dir: &Path) -> Child {
    Command::new(chrome)
        .args(["--headless=new", "--no-sandbox", "--mute-audio", "--incognito", "--hide-scrollbars", "--allow-file-access-from-files"])
        .args(["--virtual-time-budget=5000", "--window-size=900,2700"])
        .arg(format!("--user-data-dir={}", dir.join("profile").display()))
        .arg(format!("--screenshot={}", dir.join("t.png").display()))
        .arg(format!("file://{}", dir.join("t.html").display()))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

/// The finished screenshot (Chrome may stay up after writing it: it is ended here).
fn shot(mut c: Child, dir: &Path) -> Vec<u8> {
    let end = Instant::now() + Duration::from_secs(40);
    let png = loop {
        let b = std::fs::read(dir.join("t.png")).unwrap_or_default();
        if b.ends_with(b"IEND\xaeB`\x82") || Instant::now() > end {
            break b;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let _ = c.kill();
    let _ = c.wait();
    assert!(!png.is_empty(), "no screenshot in {}", dir.display());
    png
}

#[test]
fn subset_aat_faces_draw_the_same_pixels() {
    let files: Vec<Vec<u8>> = TTC.iter().filter_map(|(n, _)| std::fs::read(format!("/System/Library/Fonts/{n}.ttc")).ok()).collect();
    let (3, Ok(chrome)) = (files.len(), domcast_cdp::chrome::find_chrome_binary()) else {
        return; // not a Mac, or no Chrome
    };
    let chars: BTreeSet<char> = TEXT.chars().flat_map(|c| std::iter::once(c).chain(c.to_uppercase())).collect();
    let faces: Vec<Vec<u8>> = files.iter().zip(TTC).flat_map(|(f, (_, n))| (0..n).map(move |i| platform_face(f, i).expect("a face").bytes)).collect();
    let subsets: Vec<Vec<u8>> = faces
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let s = domcast_opt::subset_font(f, "font/ttf", &chars).unwrap_or_else(|| panic!("face {i} was not subset")).0;
            println!("face {i}: {} -> {}", f.len(), s.len());
            s
        })
        .collect();
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::env::var_os("KEEP").map_or(tmp.path().to_path_buf(), Into::into);
    // The third is the control: no font loads, so a test that can't see a difference fails.
    let sets = [("full", faces.clone()), ("subset", subsets), ("none", vec![b"x".to_vec(); 22])];
    let running: Vec<Child> = sets
        .iter()
        .map(|(name, fonts)| {
            page(&dir.join(name), fonts);
            shoot(&chrome, &dir.join(name))
        })
        .collect();
    let png: Vec<Vec<u8>> = running.into_iter().zip(&sets).map(|(c, (name, _))| shot(c, &dir.join(name))).collect();
    assert!(png[0] != png[2], "the fonts did not load");
    assert!(png[0] == png[1], "a subset face draws differently from its whole font");
}
