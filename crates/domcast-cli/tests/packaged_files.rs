//! A crate on crates.io has only its own folder. These tests keep every published crate buildable
//! from it, and the copies that makes necessary equal to their sources.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

const PUBLISHED: &[&str] = &[
    "domcast-format",
    "domcast-opt",
    "domcast-tiles",
    "domcast-cdp",
    "domcast-stream",
    "domcast-viewer",
    "domcast-cli",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for e in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                out.insert(p.strip_prefix(base).unwrap().to_path_buf(), std::fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

#[test]
fn embedded_skill_is_the_skill() {
    let (source, copy) = (files(&root().join("skills/domcast")), files(&root().join("crates/domcast-cli/assets/skill")));
    assert!(source.len() > 1);
    assert!(
        source == copy,
        "crates/domcast-cli/assets/skill is stale: rm -r it and cp -R skills/domcast crates/domcast-cli/assets/skill"
    );
}

#[test]
fn both_embedded_players_are_the_same_build() {
    for f in ["player.min.js", "media.min.js"] {
        let read = |c: &str| std::fs::read(root().join("crates").join(c).join("assets").join(f)).unwrap();
        assert!(read("domcast-cli") == read("domcast-viewer"), "{f} differs: run `pnpm --filter @domcast/player build`");
    }
}

#[test]
fn licences_are_the_root_ones() {
    let read = |p: &str| std::fs::read(root().join(p)).unwrap();
    for c in PUBLISHED {
        assert!(read(&format!("crates/{c}/LICENSE")) == read("LICENSE"), "crates/{c}/LICENSE");
    }
    assert!(read("crates/domcast-cli/THIRD_PARTY_NOTICES.md") == read("THIRD_PARTY_NOTICES.md"));
}

/// Paths of `include_str!("…")`-like macros in `text`.
fn includes(text: &str) -> Vec<String> {
    ["include_str!(", "include_bytes!(", "include!("]
        .iter()
        .flat_map(|m| text.split(m).skip(1))
        .filter_map(|rest| Some(rest.trim_start().strip_prefix('"')?.split('"').next()?.to_string()))
        .collect()
}

#[test]
fn no_published_source_includes_a_file_outside_its_crate() {
    assert_eq!(includes("include_str!(\n  \"../a.js\"), include_bytes!(\"b\")"), ["../a.js", "b"]);
    let (mut seen, mut bad) = (0, Vec::new());
    for c in PUBLISHED {
        let dir = root().join("crates").join(c);
        for (path, bytes) in files(&dir.join("src")) {
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            for inc in includes(&String::from_utf8(bytes).unwrap()) {
                seen += 1;
                // Folders below the crate at this point of the path; below zero is outside.
                let mut depth = path.components().count() as i32; // "src/" + the file's folders
                for part in Path::new(&inc).components() {
                    depth += if part == Component::ParentDir { -1 } else { 1 };
                    if depth < 0 {
                        bad.push(format!("crates/{c}/src/{}: {inc}", path.display()));
                        break;
                    }
                }
            }
        }
    }
    assert!(seen > 5, "only {seen} includes found; is the scan broken?");
    assert!(bad.is_empty(), "a published crate can't read these:\n{}", bad.join("\n"));
}
