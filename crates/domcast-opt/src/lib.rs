//! Optimization, font subsetting, WebP transcoding, CSS rewriting,
//! file-level DOM patching / PII redaction, timeline editing, and concatenation
//! for `.dcast` v1 archives.

pub mod css;
pub mod edit;
pub mod font;
pub mod optimize;
pub mod patch;
pub mod normalize;
mod rewrite;

pub use css::{
    collect_used_font_families, prune_unused_font_faces, rewrite_css_asset_urls,
    rewrite_pseudo_states,
};
pub use edit::{AudioAddition, EditOpts, compress_idle_opts, concat, edit};
pub use font::{collect_used_codepoints, is_font_asset, subset_font};
pub use optimize::{
    OptimizeOpts, OptimizeStats, collect_referenced_assets, optimize, rebalance_keyframes,
};
pub use patch::{
    PII_PRESET, PatchOp, PatchOpts, PatchReport, PatchSpec, PiiFinding, PiiKind, patch, redact_pii,
    pattern_matches, verify_no_pii, verify_patterns,
};
