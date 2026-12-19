//! EXPERIMENTAL: replay a recording as if it had been recorded at another viewport and/or
//! color-scheme preference. A pure document rewrite, so every consumer (player, frozen export,
//! video render) reflows the page itself; nothing is scaled or repainted.

use crate::schema::{ColorScheme, DcastDocument, EventPayload};

/// Replaces the recorded viewport size (meta, top-level keyframes, `vp` events; the device pixel
/// ratio is kept) and color scheme (meta, top-level keyframes). Iframe documents keep their own
/// sizes, which come from the page's layout. Approximate after a viewport change: recorded scroll
/// offsets and raw pointer coordinates still refer to the original layout (a `ptr` event's
/// element-relative `tx`/`ty` do not). Same rewrite as `retarget()` in `@domcast/player/extras`.
pub fn retarget_document(
    doc: &mut DcastDocument,
    viewport: Option<(u32, u32)>,
    color_scheme: Option<ColorScheme>,
) {
    if let Some((w, h)) = viewport {
        doc.meta.viewport.w = w;
        doc.meta.viewport.h = h;
    }
    if let Some(s) = color_scheme {
        doc.meta.color_scheme = s;
    }
    for ev in &mut doc.events {
        match &mut ev.payload {
            EventPayload::Kf(kf) => {
                if let Some((w, h)) = viewport {
                    kf.frame.vp.w = w;
                    kf.frame.vp.h = h;
                }
                if color_scheme.is_some() {
                    kf.frame.color_scheme = color_scheme;
                }
            }
            EventPayload::Vp(vp) => {
                if let Some((w, h)) = viewport {
                    vp.w = w;
                    vp.h = h;
                }
            }
            _ => {}
        }
    }
}
