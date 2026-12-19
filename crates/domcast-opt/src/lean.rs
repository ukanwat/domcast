//! `opt` never makes a file bigger, and migrates files written before the asset rules.
//!
//! - Stylesheet text becomes `text/css` assets and unreferenced assets leave the file in the
//!   codec itself (`DcastArchive::encode`), so any decode/encode migrates those.
//! - `data:` URLs stay inline in what writers write (see [`crate::data_urls`]); `opt` packs them
//!   as assets only when the file is smaller that way.
//! - Never bigger: a transform that only trades size ([`SIZE_TRANSFORMS`]) is left out when the
//!   file is no bigger without it; if the best result is still not smaller than the input, the
//!   input is kept byte for byte.

use crate::optimize::{OptimizeOpts, OptimizeStats, optimize};
use crate::data_urls::{DataUrls, decode_data_url};
use domcast_format::{DcastArchive, Result};
use std::collections::HashMap;

/// Replaces every `data:` URL in a subresource position by a packed asset of its bytes.
/// Returns how many URL values were replaced.
pub fn migrate_data_urls(archive: &mut DcastArchive) -> usize {
    let mut found: HashMap<String, (String, Vec<u8>)> = HashMap::new();
    let mut n = 0;
    let mut visitor = DataUrls::default();
    for ev in &mut archive.doc.events {
        visitor.visit_event(ev, &mut |u: &str| {
            let (mime, bytes) = decode_data_url(u).filter(|(_, b)| !b.is_empty())?;
            let hash = DcastArchive::asset_hash(&bytes);
            let frag = u.trim().split_once('#').map(|(_, f)| format!("#{f}")).unwrap_or_default();
            found.entry(hash.clone()).or_insert((mime, bytes));
            n += 1;
            Some(format!("{}{frag}", DcastArchive::asset_url(&hash)))
        });
    }
    for (_, (mime, bytes)) in found {
        archive.add_asset(bytes, mime, None);
    }
    n
}

/// The result of [`optimize_no_bigger`].
pub struct Lean {
    pub archive: DcastArchive,
    /// The encoded file to write.
    pub bytes: Vec<u8>,
    pub stats: OptimizeStats,
    /// Nothing made the file smaller: `bytes` are the input's.
    pub kept_input: bool,
    /// Size transforms left out because the file was smaller without them.
    pub skipped: Vec<&'static str>,
}

/// Transforms whose only effect is size (or seek speed, paid in size); each is kept only when
/// the file is smaller with it.
pub const SIZE_TRANSFORMS: [&str; 2] = ["keyframes", "data_urls"];

fn without(opts: &OptimizeOpts, t: &str) -> OptimizeOpts {
    let mut o = opts.clone();
    match t {
        "keyframes" => o.keyframe_every_ms = 0,
        "data_urls" => o.migrate_data_urls = false,
        _ => {}
    }
    o
}

/// Optimizes `archive`, whose current file is `input` (its encoding when `None`), and never
/// returns a bigger file.
pub fn optimize_no_bigger(archive: &DcastArchive, input: Option<&[u8]>, opts: &OptimizeOpts) -> Result<Lean> {
    let input = match input {
        Some(b) => b.to_vec(),
        None => archive.encode()?,
    };
    let run = |o: &OptimizeOpts| -> Result<(DcastArchive, OptimizeStats, Vec<u8>)> {
        let (a, s) = optimize(archive, o)?;
        let b = a.encode()?;
        Ok((a, s, b))
    };
    let mut cur_opts = opts.clone();
    let mut best = run(&cur_opts)?;
    let mut skipped = Vec::new();
    for t in SIZE_TRANSFORMS {
        let applied = match t {
            "keyframes" => best.1.keyframes_inserted > 0,
            "data_urls" => best.1.data_urls_migrated > 0,
            _ => false,
        };
        if !applied {
            continue;
        }
        let o = without(&cur_opts, t);
        let cand = run(&o)?;
        if cand.2.len() <= best.2.len() {
            best = cand;
            cur_opts = o;
            skipped.push(t);
        }
    }
    let (archive_out, stats, bytes) = best;
    if bytes.len() >= input.len() {
        return Ok(Lean {
            archive: archive.clone(),
            bytes: input,
            stats,
            kept_input: true,
            skipped,
        });
    }
    Ok(Lean {
        archive: archive_out,
        bytes,
        stats,
        kept_input: false,
        skipped,
    })
}
