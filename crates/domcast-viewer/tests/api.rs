//! Headless checks of the public API (opening a window needs a display; that part is
//! covered by tests/fidelity/compare.sh and the --snapshot runs in the README).

use domcast_viewer::{ViewerError, check_file, read_title};
use flate2::Compression;
use flate2::write::GzEncoder;
use std::io::Write;
use std::path::{Path, PathBuf};

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dcast-viewer-api-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn write_dcast(path: &Path, json: &str) {
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(json.as_bytes()).unwrap();
    let gz = gz.finish().unwrap();
    let mut out = b"DCAST\x01\x00\x00".to_vec();
    out.extend_from_slice(&(gz.len() as u32).to_le_bytes());
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&gz);
    std::fs::write(path, out).unwrap();
}

#[test]
fn reads_title_from_meta() {
    let p = tmp("titled.dcast");
    write_dcast(
        &p,
        r#"{"v":1,"meta":{"title":"  Checkout flow ","viewport":{"w":1000,"h":500,"dpr":2}},"assets":{},"events":[]}"#,
    );
    check_file(&p).unwrap();
    assert_eq!(read_title(&p).unwrap().as_deref(), Some("Checkout flow"));

    let untitled = tmp("untitled.dcast");
    write_dcast(
        &untitled,
        r#"{"v":1,"meta":{"title":""},"assets":{},"events":[]}"#,
    );
    assert_eq!(read_title(&untitled).unwrap(), None);
}

#[test]
fn rejects_missing_and_non_dcast_files_with_cli_exit_codes() {
    let missing = tmp("missing.dcast");
    let e = check_file(&missing).unwrap_err();
    assert!(matches!(e, ViewerError::Io { .. }));
    assert_eq!(e.exit_code(), 3);

    let bad = tmp("bad.dcast");
    std::fs::write(&bad, b"PK\x03\x04 not a recording").unwrap();
    let e = check_file(&bad).unwrap_err();
    assert!(matches!(e, ViewerError::InvalidFile { .. }));
    assert_eq!(e.exit_code(), 2);

    let short = tmp("short.dcast");
    std::fs::write(&short, b"DCAST").unwrap();
    assert_eq!(check_file(&short).unwrap_err().exit_code(), 2);

    let truncated = tmp("truncated.dcast");
    let mut t = b"DCAST\x01\x00\x00".to_vec();
    t.extend_from_slice(&1000u32.to_le_bytes());
    t.extend_from_slice(&4u32.to_le_bytes());
    std::fs::write(&truncated, t).unwrap();
    assert!(matches!(
        read_title(&truncated).unwrap_err(),
        ViewerError::InvalidFile { .. }
    ));
}

/// The embedded player must be the one `pnpm build` produces from packages/player.
/// Skipped when the player hasn't been built in this checkout.
#[test]
fn embedded_player_matches_package_build() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let built = root.join("../../packages/player/dist/player.min.js");
    let Ok(built) = std::fs::read(&built) else {
        eprintln!("skipped: packages/player/dist/player.min.js not built");
        return;
    };
    let embedded = std::fs::read(root.join("assets/player.min.js")).unwrap();
    assert!(
        embedded == built,
        "crates/domcast-viewer/assets/player.min.js is stale: \
         run `cd packages/player && pnpm build` and copy dist/player.min.js"
    );
}
