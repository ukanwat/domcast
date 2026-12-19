//! Every recording the repo keeps as a test fixture verifies: a fixture is what a writer made,
//! so one that fails the invariants is either a writer bug or a stale file, and tests that play
//! it would test something no current writer produces. Hostile inputs (`*bomb*`) are the
//! exception: they exist to fail decoding.

use domcast_format::{DcastArchive, verify_invariants};
use std::path::{Path, PathBuf};

fn fixtures(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for group in ["crates", "packages"] {
        let Ok(dirs) = std::fs::read_dir(root.join(group)) else { continue };
        for d in dirs.flatten() {
            let mut stack = vec![d.path().join("tests").join("fixtures")];
            while let Some(dir) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&dir) else { continue };
                for e in entries.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if p.extension().is_some_and(|x| x == "dcast") && !p.file_name().unwrap().to_string_lossy().contains("bomb") {
                        out.push(p);
                    }
                }
            }
        }
    }
    out.sort();
    out
}

#[test]
fn committed_fixtures_verify() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let files = fixtures(&root);
    assert!(files.iter().any(|p| p.ends_with("packages/player/tests/fixtures/focus-invite.dcast")), "fixtures found: {files:?}");
    let bad: Vec<String> = files
        .iter()
        .filter_map(|p| {
            let archive = DcastArchive::decode(&std::fs::read(p).unwrap()).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
            let v = verify_invariants(&archive);
            (!v.is_empty()).then(|| format!("{}: {v:?}", p.display()))
        })
        .collect();
    assert!(bad.is_empty(), "fixtures that do not verify:\n{}", bad.join("\n"));
}
