//! `.dcast` v1 binary container codec, schema types, zero-trust sanitizer,
//! virtual DOM state reconstructor, inspector, Playwright test generator,
//! and structural invariant verifier.

pub mod annotate;
pub mod codec;
pub mod depth;
pub mod freeze;
pub mod ops;
pub mod retarget;
pub mod retime;
pub mod sanitize;
pub mod schema;
pub mod selector;
pub mod semdiff;
pub mod sheet_text;
pub mod state;
pub mod timeline;
pub mod urls;

pub use annotate::{add_annotation, list_annotations, remove_annotations, retime_annotations};
pub use urls::{drop_dead_font_faces, inert_in_replay, CssUrl, ElementIndex, SrcsetCandidate, css_urls, map_css_urls, map_selector_pseudos, UrlAttr, format_srcset, is_self_contained_url, parse_srcset, subresource_attr};
pub use depth::{CLIPPED_ATTR, DepthClamp, MAX_DOM_DEPTH, clip_tree, tree_height};
pub use codec::{DcastArchive, TimelineEncoding, asset_keys, default_encoding, document_json, set_default_encoding, DcastError, HEADER_LEN, MAX_INFLATE_RATIO, MAX_JSON_BYTES, MAX_JSON_DEPTH, Result, parse_document, parse_json};
pub use freeze::{FreezeOpts, FreezeReport, freeze_html, resolve_color_scheme_css};
pub use retarget::retarget_document;
pub use retime::{TimeMap, retime, verify_times};
pub use ops::{OpError, OpErrorKind, OpResult, state_at};
pub use sanitize::{
    FORBIDDEN_TAGS, SanitizeStats, URI_ATTRS, css_has_forbidden_uri, extract_css_urls,
    has_forbidden_uri, is_external_http_url, is_forbidden_attr, is_forbidden_meta,
    is_forbidden_tag, is_uri_attr, sanitize_archive, sanitize_css, sanitize_document,
    sanitize_frame, sanitize_node, sanitize_stylesheet,
};
pub use schema::{
    ANNOTATION_KINDS, ASSET_URL_PREFIX, Annotation, AnnotationTarget, AssetEntry, AudioKind, AudioTrack, CanEvent,
    ColorScheme, CssEvent, CssOp, ENC_GZIP, ScrollbarKind, Scrollbars, compressible_mime,
    DcastDocument, DcastEvent, DcastMeta, DomNode, EventPayload, Extra, FLAG_HAS_AUDIO, FLAG_HAS_TRACE,
    FLAG_SANITIZED, FLAG_STRUCTURED, FLAGS_MUST_UNDERSTAND, FLAGS_UNDERSTOOD, FORMAT_VERSION, FrameSnapshot, InpEvent, InputState, KfEvent, Locator, LogEvent,
    AudEvent, LogLevel, MAGIC, MarkEvent, MarkerEntry, MediaEvent, MediaKind, MutAdd, MutEvent, Namespace, NavEvent, NavKind,
    NetEvent, PageEntry, PtrEvent, PtrKind, ScrEvent, SelEvent, ShadowMode, StyleSheetRecord,
    TileEvent, TopLayerKind, TopLayerState, Transition, UnknownEvent, Viewport, VpEvent,
};
pub use semdiff::{
    AssetDiff, AssetRef, ChangeOp, DiffSide, DiffSummary, DomChange, SemanticDiff, SheetRef,
    StyleDiff, format_semantic_diff, semantic_diff, truncate_changes,
};
pub use sheet_text::{CSS_MIME, SheetTexts, for_each_sheet_text, sheet_text_ref};
pub use selector::{MatchDependency, AttrMatcher, AttrOp, Combinator, ComplexSelector, CompoundSelector, ElementView, SelectorList};
pub use state::{
    ClickSummary, ConsoleErrorSummary, CursorState, FailedNetSummary, InputDiff, InspectAtOpts,
    InspectAtResult, InvariantViolation, SearchHit, SizeStats, TimelineDiff, TimelineSummary,
    VNode, VerifyReport, VirtualDom, filter_summary_fields, format_diff, format_summary,
    generate_playwright_test, inspect_at, inspect_diff, inspect_summary, reconstruct_at,
    search_timeline, verify_archive, verify_invariants, verify_mutation_consistency, verify_node_invariants, verify_warnings,
};

/// Puts events in timeline order (SCHEMA.md §2: `t` non-decreasing): by `t`, and at equal `t`
/// state events before media events (`tile`, `aud`), otherwise as given. A recorder emits two
/// tracks, each in time order: state (keyframes, diffs, input) as reads finish, and media as it
/// is captured; a file holds them merged.
pub fn sort_events(events: &mut [DcastEvent]) {
    events.sort_by_key(|e| (e.t, matches!(e.payload, EventPayload::Tile(_) | EventPayload::Aud(_))));
}

#[cfg(test)]
mod sort_tests {
    use super::*;

    /// State and media are two tracks, each in time order; merged, `t` never goes back and a
    /// tile frame at a keyframe's `t` follows it.
    #[test]
    fn merges_state_and_media_tracks_by_time_state_first() {
        let tile = |t: u64| DcastEvent::new(t, EventPayload::Tile(TileEvent { epoch: 1, id: 2, w: 2, h: 2, css_box: None, a: Some("aa".into()), key: false, codec: None, drm: false, snd: false, extra: Default::default() }));
        let mark = |t: u64| DcastEvent::new(t, EventPayload::Mark(MarkEvent { name: "m".into(), label: None, id: None, sel: None, data: None, extra: Default::default() }));
        // As emitted: media at capture time, a state read later stamped at its start.
        let mut evs = vec![mark(0), tile(50), tile(80), mark(60), mark(80), tile(90)];
        sort_events(&mut evs);
        let order: Vec<(u64, &str)> = evs.iter().map(|e| (e.t, e.payload.code())).collect();
        assert_eq!(order, vec![(0, "mark"), (50, "tile"), (60, "mark"), (80, "mark"), (80, "tile"), (90, "tile")]);
    }
}
