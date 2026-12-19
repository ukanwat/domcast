//! `.dcast` v1 binary container codec, schema types, zero-trust sanitizer,
//! virtual DOM state reconstructor, inspector, Playwright test generator,
//! and structural invariant verifier.

pub mod codec;
pub mod sanitize;
pub mod schema;
pub mod selector;
pub mod sheet_text;
pub mod state;
pub mod urls;

pub use urls::{CssUrl, ElementIndex, SrcsetCandidate, css_urls, map_css_urls, UrlAttr, format_srcset, is_self_contained_url, parse_srcset, subresource_attr};
pub use codec::{DcastArchive, DcastError, HEADER_LEN, Result};
pub use sanitize::{
    FORBIDDEN_TAGS, SanitizeStats, URI_ATTRS, css_has_forbidden_uri, extract_css_urls,
    has_forbidden_uri, is_external_http_url, is_forbidden_attr, is_forbidden_meta,
    is_forbidden_tag, is_uri_attr, sanitize_archive, sanitize_css, sanitize_document,
    sanitize_frame, sanitize_node, sanitize_stylesheet,
};
pub use schema::{
    ASSET_URL_PREFIX, AssetEntry, ENC_GZIP, ScrollbarKind, Scrollbars, compressible_mime, AudioKind, AudioTrack, CanEvent, MediaEvent, MediaKind, ColorScheme, CssEvent, CssOp,
    DcastDocument, DcastEvent, DcastMeta, DomNode, EventPayload, FLAG_HAS_AUDIO, FLAG_HAS_TRACE,
    FLAG_SANITIZED, FORMAT_VERSION, FrameSnapshot, InpEvent, InputState, KfEvent, Locator, LogEvent,
    LogLevel, MAGIC, MarkEvent, MarkerEntry, MutAdd, MutEvent, Namespace, NavEvent, NavKind,
    NetEvent, PageEntry, PtrEvent, PtrKind, ScrEvent, SelEvent, ShadowMode, StyleSheetRecord,
    TopLayerKind, TopLayerState, Viewport, VpEvent,
};
pub use sheet_text::{CSS_MIME, SheetTexts, for_each_sheet_text, sheet_text_ref};
pub use selector::{AttrMatcher, AttrOp, Combinator, ComplexSelector, CompoundSelector, ElementView, SelectorList};
pub use state::{
    ClickSummary, ConsoleErrorSummary, CursorState, FailedNetSummary, InputDiff, InspectAtOpts,
    InspectAtResult, InvariantViolation, SearchHit, SizeStats, TimelineDiff, TimelineSummary,
    VNode, VirtualDom, format_diff, format_summary, generate_playwright_test, inspect_at,
    inspect_diff, inspect_summary, reconstruct_at, search_timeline, verify_invariants,
};
