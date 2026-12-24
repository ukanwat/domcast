//! Optimization, font subsetting, WebP transcoding, CSS rewriting,
//! file-level DOM patching / PII redaction, timeline editing, and concatenation
//! for `.dcast` v1 archives.

#[cfg(feature = "harfbuzz")]
mod aat;
pub mod chars;
pub mod data_urls;
pub mod edit;
mod fields;
pub mod font;
#[cfg(feature = "harfbuzz")]
mod hb;
#[cfg(feature = "html")]
mod html;
mod insert;
pub mod lean;
pub mod optimize;
pub mod patch;
pub mod normalize;
mod rewrite;
mod secrets;
mod strings;

pub use chars::{Chars, add_css};
pub use edit::{AudioAddition, EditOpts, compress_idle_opts, concat, edit};
pub use data_urls::{DataUrls, decode_data_url, is_data_url};
pub use lean::{Lean, SIZE_TRANSFORMS, migrate_data_urls, optimize_no_bigger};
pub use strings::is_text_mime;
pub use font::{collect_used_codepoints, is_font_asset, subset_font, subset_font_for, Features};
pub use optimize::{
    OptimizeOpts, OptimizeStats, optimize, rebalance_keyframes,
};
pub use insert::Position;
pub use patch::{
    LivePatch, PII_PRESET, PatchOp, PatchOpts, PatchReport, PatchSpec, PiiFinding, PiiKind, patch,
    redact_pii, verify_no_pii, verify_patched, verify_patterns,
};
