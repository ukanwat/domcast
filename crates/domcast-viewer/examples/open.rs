//! cargo run -p domcast-viewer --example open -- recording.dcast [start_ms]

use domcast_viewer::{ViewerOptions, open};
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next().map(PathBuf::from) else {
        eprintln!("usage: open <file.dcast> [start_ms]");
        std::process::exit(2);
    };
    let opts = ViewerOptions {
        start_ms: args.next().and_then(|s| s.parse().ok()).unwrap_or(0),
        copy_mode: false,
        ..Default::default()
    };
    if let Err(e) = open(&path, opts) {
        eprintln!("{e}");
        std::process::exit(e.exit_code());
    }
}
