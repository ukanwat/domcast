//! WebAssembly binding of the `domcast-cdp` recording engine (`@domcast/engine`).
//!
//! This is the CLI's recorder, not a port of it: the same [`RecordingSession`] and
//! [`RecorderEngine`](domcast_cdp::RecorderEngine) driven exactly like the native host
//! (`CdpRecorder`): setup, an event loop, a 50 ms tick loop, begin, wait for the first keyframe;
//! at stop a 100 ms settle, the final state read, the self-check, packing and encoding. Only the
//! transport differs: a JS function `send(sessionId, method, params) -> Promise<result>` and
//! events pushed with [`Recorder::push_event`]. Hosts: Playwright's `CDPSession` and the
//! extension's `chrome.debugger`.
//!
//! [`metrics`] (element and word counts of a page state) builds everywhere; the binding only
//! for `wasm32`.

pub mod metrics;

#[cfg(target_arch = "wasm32")]
mod binding;
