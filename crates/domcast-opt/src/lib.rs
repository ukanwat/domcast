//! Optimization, font subsetting, WebP transcoding, CSS rewriting,
//! file-level DOM patching / PII redaction, timeline editing, and concatenation
//! for `.dcast` v1 archives.

#[cfg(feature = "harfbuzz")]
mod aat;
pub mod css;
pub mod data_urls;
pub mod edit;
mod fields;
pub mod font;
#[cfg(feature = "harfbuzz")]
mod hb;
pub mod lean;
pub mod optimize;
pub mod patch;
pub mod normalize;
mod rewrite;
mod secrets;
mod strings;

pub use css::{collect_used_font_families, prune_unused_font_faces, rewrite_css_asset_urls};
pub use edit::{AudioAddition, EditOpts, compress_idle_opts, concat, edit};
pub use data_urls::{DataUrls, decode_data_url, is_data_url};
pub use lean::{Lean, SIZE_TRANSFORMS, migrate_data_urls, optimize_no_bigger};
pub use strings::is_text_mime;
pub use font::{collect_used_codepoints, is_font_asset, subset_font, subset_font_for, Features};
pub use optimize::{
    OptimizeOpts, OptimizeStats, collect_referenced_assets, optimize, rebalance_keyframes,
};
pub use patch::{
    LivePatch, PII_PRESET, PatchOp, PatchOpts, PatchReport, PatchSpec, PiiFinding, PiiKind, patch,
    redact_pii, pattern_matches, verify_no_pii, verify_patterns,
};
