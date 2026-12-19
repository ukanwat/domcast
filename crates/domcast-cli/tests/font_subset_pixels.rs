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

/// A page that draws `body` (`FONT`: the family) in every font, with the fonts in `dir`.
fn page(dir: &Path, fonts: &[Vec<u8>], body: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let mut html = String::from("<!doctype html><meta charset=utf-8><style>p{font-size:17px;line-height:20px;margin:0;white-space:nowrap}</style>");
    for (i, f) in fonts.iter().enumerate() {
        std::fs::write(dir.join(format!("{i}.ttf")), f).unwrap();
        html.push_str(&format!("<style>@font-face{{font-family:f{i};src:url({i}.ttf)}}</style>"));
        html.push_str(&body.replace("FONT", &format!("f{i},monospace")));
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
    let body: String = STYLES.iter().map(|s| format!("<p style='font-family:FONT;{s}'>{TEXT}</p>")).collect();
    same_pixels(&chrome, faces, subsets, &body);
}

/// A subset for text whose CSS asks for no layout features draws it as the whole font does,
/// whatever a browser turns on of its own accord: list numbers (tabular), fractions, vertical
/// text, the spacing of CJK punctuation, forms by language.
#[test]
fn a_subset_for_text_that_asks_for_no_features_draws_the_same_pixels() {
    let Ok(chrome) = domcast_cdp::chrome::find_chrome_binary() else { return };
    let sys = "/System/Library/Fonts";
    let files = [format!("{sys}/Supplemental/STIXTwoText.ttf"), format!("{sys}/Avenir Next.ttc"), format!("{sys}/\u{30d2}\u{30e9}\u{30ae}\u{30ce}\u{89d2}\u{30b4}\u{30b7}\u{30c3}\u{30af} W3.ttc"), "/usr/share/fonts/opentype/inter/Inter-Regular.otf".to_string()];
    let faces: Vec<Vec<u8>> = files.iter().filter_map(|f| platform_face(&std::fs::read(f).ok()?, 0)).map(|f| f.bytes).collect();
    if faces.is_empty() {
        return; // a host without such fonts
    }
    const CJK: &str = "\u{300c}\u{65e5}\u{672c}\u{300d}\u{3001}\u{30fc}\u{3083}\u{ff08}\u{8a9e}\u{ff09}\u{3002}";
    let chars: BTreeSet<char> = TEXT.chars().chain(CJK.chars()).chain("1/2 3\u{2044}4 0123456789.".chars()).flat_map(|c| std::iter::once(c).chain(c.to_uppercase()))
        // (What the live subsets add for vertical text: characters' vertical forms.)
        .chain('\u{fe10}'..='\u{fe4f}')
        .collect();
    let mut saved = false;
    let subsets = faces
        .iter()
        .map(|f| {
            let s = domcast_opt::subset_font_for(f, "font/ttf", &chars, domcast_opt::Features::Unasked).expect("a subset").0;
            let all = domcast_opt::subset_font(f, "font/ttf", &chars).expect("a subset").0;
            println!("{} -> {} (every feature: {})", f.len(), s.len(), all.len());
            saved |= s.len() * 10 < all.len() * 9;
            s
        })
        .collect();
    assert!(saved, "fewer features, fewer glyphs");
    let body = format!(
        "<p style='font-family:FONT'>{TEXT} 3\u{2044}4 11\u{2044}20</p><ol start=109 style='font:17px FONT;margin:0'><li>1<li>2</ol><p lang=ja style='font-family:FONT'>{CJK}{CJK}</p><p lang=zh-Hant style='font-family:FONT;text-transform:uppercase'>{CJK}affix</p><p lang=ja style='font-family:FONT;writing-mode:vertical-rl;height:190px'>{CJK} fi 12</p>"
    );
    same_pixels(&chrome, faces, subsets, &body);
}

/// `body` drawn with the whole fonts and with their subsets is the same picture.
fn same_pixels(chrome: &Path, faces: Vec<Vec<u8>>, subsets: Vec<Vec<u8>>, body: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::env::var_os("KEEP").map_or(tmp.path().to_path_buf(), |k| Path::new(&k).join(faces.len().to_string()));
    // The third is the control: no font loads, so a test that can't see a difference fails.
    let none = vec![b"x".to_vec(); faces.len()];
    let sets = [("full", faces), ("subset", subsets), ("none", none)];
    let running: Vec<Child> = sets
        .iter()
        .map(|(name, fonts)| {
            page(&dir.join(name), fonts, body);
            shoot(chrome, &dir.join(name))
        })
        .collect();
    let png: Vec<Vec<u8>> = running.into_iter().zip(&sets).map(|(c, (name, _))| shot(c, &dir.join(name))).collect();
    assert!(png[0] != png[2], "the fonts did not load");
    assert!(png[0] == png[1], "a subset face draws differently from its whole font");
}
