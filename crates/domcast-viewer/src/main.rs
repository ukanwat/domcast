//! Standalone viewer binary: what `Domcast.app` / the Windows and Linux file
//! associations launch until `domcast play` ships it. Same flags as `domcast play`.
//!
//! domcast-viewer [FILE.dcast ...] [--start MS] [--autoplay] [--loop] [--copy]
//!                [--title TEXT] [--size WxH]

use domcast_viewer::ViewerOptions;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: domcast-viewer [FILE.dcast ...] [--start MS] [--autoplay] [--loop] \
[--copy] [--title TEXT] [--size WxH]";

fn main() -> ExitCode {
    let (paths, opts) = match parse(std::env::args().skip(1)) {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("domcast-viewer: {msg}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match domcast_viewer::run(paths, opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("domcast-viewer: {e}");
            ExitCode::from(e.exit_code() as u8)
        }
    }
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<(Vec<PathBuf>, ViewerOptions), String> {
    let mut paths = Vec::new();
    let mut opts = ViewerOptions::default();
    while let Some(a) = args.next() {
        let mut value = |name: &str| args.next().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "-h" | "--help" => return Err("help".into()),
            "--start" => {
                opts.start_ms = value("--start")?
                    .parse()
                    .map_err(|_| "--start takes milliseconds")?
            }
            "--autoplay" => opts.autoplay = true,
            "--loop" => opts.loop_playback = true,
            "--copy" => opts.copy_mode = true,
            "--title" => opts.title = Some(value("--title")?),
            "--size" => {
                let v = value("--size")?;
                let (w, h) = v.split_once('x').ok_or("--size takes WxH")?;
                opts.size = Some((
                    w.parse().map_err(|_| "--size takes WxH")?,
                    h.parse().map_err(|_| "--size takes WxH")?,
                ));
            }
            "--snapshot" => opts.snapshot = Some(PathBuf::from(value("--snapshot")?)),
            "--drop-after-load" => {
                opts.drop_after_load = Some(PathBuf::from(value("--drop-after-load")?))
            }
            // Process serial number macOS may add when launched from Finder.
            s if s.starts_with("-psn_") => {}
            s if s.starts_with('-') => return Err(format!("unknown flag {s}")),
            _ => paths.push(PathBuf::from(a)),
        }
    }
    Ok((paths, opts))
}
