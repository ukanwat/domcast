# domcast-cdp

Engine-first recorder for `domcast`. It turns a Chrome page's Chrome DevTools Protocol (CDP) stream into a `.dcast` timeline.

| Part | Feature | Builds for wasm32 | What it is |
|---|---|---|---|
| `engine` | always | yes | Transport-agnostic recording core: `RecorderEngine`, `RecordingSession`, `CdpTransport`, `EventSink`, `ArchiveSink` |
| `chrome`, `client`, `recorder` | `native` (default) | no | Chrome launch/attach, WebSocket `WsTransport`, `CdpRecorder` |
| `render`, `guide`, `verify`, `server` | `native` | no | Frame-stepped video export, Markdown guide, live replay check |

```sh
cargo build -p domcast-cdp                                   # native (CLI)
cargo build -p domcast-cdp --no-default-features \
  --target wasm32-unknown-unknown                            # core only (extension)
```

The core depends only on `domcast-format`, `serde_json`, `futures-util` (for a runtime-agnostic
async mutex), `regex`, `url`, `sha2`, `hex` and `base64`. It has no tokio, sockets, filesystem
access, `std::time::Instant` or wall clock. The host injects time.

## Principles

1. **The engine is truth.** DOM, CSS, values, layout facts and bytes come from Chrome through CDP. In-page code only reports *that* the user did something.
2. **Record state; events only say where.** DOM events mark which subtrees changed; the engine re-reads those subtrees and diffs states. Nothing is reconstructed from events.
3. **One event format for files and streams.** A sink receives the same events whether it writes a `.dcast` or streams them.
4. **DOM where DOM is truth, real media bytes where media is, pixels only where pixels are truth** (canvas, blob/MSE video: `opaque`).
5. **Recordings verify themselves.** The stop-time self-check replays the stream against the engine's final state; drift, late reads and unreadable frames make `rec` fail (exit 6) instead of reporting ok.

## How state is read

- **Full reads** (the document, its values, every child frame): `DOMSnapshot.captureSnapshot` + `Page.getLayoutMetrics` + the structure. Only the first read of a document uses `DOM.getDocument` (it pushes the tree so the DOM agent reports changes, and numbers nodes); later full reads use `DOM.describeNode` on the document root, which reads the same state without renumbering, so node ids stay stable for the document's life. Deep trees are read in chunks of depth 100 (Chrome's CBOR converter cannot serialize deeper responses). Full reads run for a new document (a main-frame commit or `documentUpdated`), a resync, and until the document's first keyframe; a child frame's commit only re-reads its owner element. Readiness signals (load, fonts, first sheets) ask for the read that shows the document and are moot once it is shown, so they never put a full read in front of later changes. The heartbeat is not a full read: it re-reads the shown document as a round-robin of subtree chunks of at most 2000 nodes, spread over about a second, and starts each cycle by re-reading sheets, the top layer and child frames; a change waits behind at most one chunk.
- **Subtree reads** (everything else): DOM events mark subtree roots and single nodes dirty; a read describes just those, reads the live values of value-bearing nodes in the isolated world, and diffs only the affected units. A move whose two events land in different reads is a move, never a duplicate (`add` of a live id is a move everywhere: recorder, reconstructor, player; the verifier rejects anything else).
- **Timestamps** are a read's start, the earliest moment its state holds; events produced while a read is in flight are emitted around it in time order.
- **Order, not time, decides drift.** CDP delivers a connection's events and responses in order; the transport keeps that order (each response carries the wire position of the last event before it, and `send_ordered` returns a state read only after the event loop handled those events). A heartbeat read is then compared with exactly the changes reported before it: whatever it finds that no prior event marked is drift.
- **Nothing starves a read.** Sheet text and asset byte reads run off the event loop and the tick (`RecordingSession::pump`, sheets first), so neither waits on them; a changed sheet is marked and re-read at most 4 per tick; readiness for a first keyframe waits only for first-time sheet reads.

## Streaming

There is one path: dirty-subtree reads feed `EventSink::on_event` in timeline order, the same events a file gets. A live sink plugs in at the seam below; nothing else changes.

## The seam

```text
             CdpTransport                       EventSink
 browser ── send(method, params) ──▶ engine ── on_event(DcastEvent)  ──▶ ArchiveSink (.dcast file)
        ◀── next_event()/handle_event ───────── on_asset(key, mime, bytes)  or a live sink later
                                              └ on_end(DcastMeta)
```

### `CdpTransport`: how the engine talks to a page

```rust
pub trait CdpTransport: MaybeSend + MaybeSync {
    /// Send a CDP command to the recorded page; resolves to the CDP `result` object.
    fn send(&self, method: &str, params: Value)
        -> impl Future<Output = Result<Value, TransportError>> + MaybeSend;
    /// Next event of the recorded page (`None` when closed).
    fn next_event(&self) -> impl Future<Output = Option<TransportEvent>> + MaybeSend;
}
```

- The transport owns scoping: flattened `sessionId` natively, the `tabId` with `chrome.debugger`. It also owns timeouts. The engine only sees page-level `method` and `params`.
- `MaybeSend`/`MaybeSync` mean `Send`/`Sync` on native targets and nothing on `wasm32`, where JS futures are `!Send`.
- Push-style hosts may skip `next_event` (return `None`) and call `RecordingSession::handle_event(TransportEvent)` from their event callback.
- A transport that drops events (for example a lagging channel) should emit `RESYNC_EVENT` (`"Domcast.resync"`). The engine then re-snapshots the DOM and continues with a fresh keyframe.
- Natively this is `WsTransport` (tokio-tungstenite). In the extension it is a wasm-bindgen wrapper.

### Extension (`chrome.debugger`) host sketch

The wasm-bindgen glue is not in this crate:

```text
chrome.debugger.attach({tabId}, "1.3")
transport.send(m, p)      = chrome.debugger.sendCommand({tabId}, m, p)   // Promise -> Future
chrome.debugger.onEvent   -> session.handle_event(TransportEvent { method, params })
setInterval(100ms)        -> session.tick()
clock                     = performance.now() since start
session.setup(); session.begin(); ... session.end() / finish()
```

### `RecordingSession`: the async driver (no runtime, no timers)

`setup()` enables domains and installs the reporter. `begin()` navigates if a URL is given. `run()` is the event loop. `tick()` (every ~50 ms) starts state reads, periodic keyframes and canvas frames; its reads are ordered after the events that preceded them (`CdpTransport::send_ordered`). `pump()` runs sheet and asset byte reads off the event loop and the tick; call it from its own loop. `mark()` adds a marker. `end()` emits `on_end`; with `ArchiveSink`, `finish()` returns a `PendingArchive`. Under the session sits the sans-IO `RecorderEngine`, usable on its own: `handle_event(method, params, now_ms)`, `handle_response(followup, result, now_ms)` and `tick(now_ms)` all return `Vec<CdpCommand>` to send. See `tests/engine_sansio.rs`.

### `EventSink`: where the recording goes

`on_event` receives finished `.dcast` events in timeline order: `t` is ms since the first keyframe and never decreases, and the first event is a `kf` at `t=0`. `on_asset` receives the exact bytes Chrome loaded, keyed by URL (or by `tile:<hash>` for the access units of `tile` events). `on_end` receives the final `DcastMeta`. URLs in events are original page URLs. Packing them into `dcast://a/<hash>`, inlining `@import`, sanitizing and setting flags is `ArchiveSink`/`PendingArchive::finalize`'s job. The live stream (`rec --stream`, `domcast-stream`) observes the same calls through a `Tap` and resolves assets itself.

## Engine-first capture: who provides what

Everything that determines rendered appearance comes from the engine through CDP. The page
contributes only interaction signals.

| Data | Source |
|---|---|
| DOM tree, incl. closed shadow roots and same-process iframes | `DOM.getDocument` once per document, then `DOM.describeNode` (pierce, chunked by depth) → engine-side mirror |
| DOM changes | `DOM.childNodeInserted/Removed`, `setChildNodes` (after `DOM.requestChildNodes`), `attributeModified/Removed`, `characterDataModified`, `shadowRootPushed/Popped`, `childNodeCountUpdated`, `documentUpdated` |
| Keyframes | Serialized from the mirror (no page JS). Form values and `<img>.currentSrc` come from `DOMSnapshot.captureSnapshot`; window scroll and viewport from `Page.getLayoutMetrics` |
| Stylesheets | `CSS.styleSheetAdded/Changed/Removed` plus `DOM.adoptedStyleSheetsModified`. Text is read from the sheet's live `cssRules` via `DOM.resolveNode` + `Runtime.callFunctionOn` in the isolated world; for cross-origin sheets the fallback is `CSS.getStyleSheetText`. `<style>`/`<link rel=stylesheet>` are recorded as `<style>` holding that text, so cascade order is kept |
| Bytes (images, fonts, CSS, SVG, media) | `Network.getResponseBody` on `loadingFinished` of successful responses (a 206 only when it covers the whole resource); `Page.getResourceTree` + `getResourceContent` for what loaded before the attach (read at the attach, and at stop). Blink drops the bytes of fonts and media once it decoded them, so those come from the browser's own loader (`Network.loadNetworkResource`: its cache first, no cookies to another origin) and must have the size the page loaded. Nothing is ever fetched outside the browser: a reference Chrome never loaded is removed and reported as unresolved; one it did load but cannot give again is reported as lost, and the recording as not faithful |
| Click target, selector, label, locator | The event's own target (reporter handle → `DOM.describeNode`); keyboard clicks use the target's box centre. Hover uses `DOM.getNodeForLocation`. Locator role/name from `Accessibility.getPartialAXTree` |
| Focus/input/scroll/selection targets | The reporter keeps the event target in a handle table; the engine takes it via `Runtime.evaluate` (isolated world) → `DOM.requestNode` |
| Input values, element scroll offsets | `Runtime.callFunctionOn` on the resolved node (`value`/`checked`/`selectedIndex`, `scrollLeft/Top`); passwords are masked |
| Top layer (modal dialogs, popovers) | `DOM.topLayerElementsUpdated` + `DOM.getTopLayerElements` |
| Navigation | `Page.frameNavigated` / `documentUpdated` (new epoch + `nav{load}` + `kf`), `Page.navigatedWithinDocument` (`nav{spa}`) |
| Console/network trace (`--trace`) | `Runtime.consoleAPICalled`, `Runtime.exceptionThrown`, `Network.*` |

**In-page code (`engine::boot::INTERACTION_JS`)** is about 40 lines installed with `Page.addScriptToEvaluateOnNewDocument({worldName:"domcast", runImmediately:true})`. It runs only in an isolated world and reports through a `Runtime.addBinding` scoped to that world, so page scripts can neither see nor spoof it. It registers passive capture-phase listeners for pointer move/down/up/click, scroll, input/change, focus, selectionchange and resize. It never reads or serializes DOM or CSS.

**Cannot come from the DOM/CSS domains:**
- **Pixels of pixel-only elements** (canvas 2D/WebGL, `<video>` with a `blob:`/MediaSource or no source): video tiles from the engine's compositor (`Page.startScreencast`, plus a device-pixel `Page.captureScreenshot` at DPR > 1), cropped to each element's content box, encoded as VP9 per element (`domcast-tiles`, see its README). Tainted and WebGL canvases work alike; nothing is read through page JS. The screencast runs only while such elements exist. `RecordOpts { tiles: false }` falls back to the old `toDataURL` `can` snapshots.
- **Live form state.** `value` and `checked` are not DOM attributes. Values come from `DOMSnapshot` at keyframes and from `callFunctionOn` on input events.
- **Element scroll offsets between keyframes.** These are read by `callFunctionOn` when the reporter signals a scroll.

**Also recorded:** out-of-process iframes (`Target.setAutoAttach`, flattened, one engine session each; a child whose reads fail is given up and counted as `unreadable_frames`), media playback state (`media` events, presented-frame time while paused), focus with `:focus-visible` (`fv`), canvas pixels (a key tile frame with tiles, else the latest `can` bitmap) and focus re-stated after every keyframe.

**Known limits:**
- Changes inside out-of-process frames are read per frame (whole child document), not per subtree; their nodes deeper than 100 levels are read only by full reads.
- Scroll positions of elements inside closed shadow roots; the reporter sees the retargeted host.
- Audio of MSE/blob videos (only their pixels are tiled), and pixels of protected (EME) video, which get a placeholder.
- Tiles of pixel elements inside out-of-process iframes, and parts of a tile covered by other content are baked into it.
- `ArchiveSink` keeps the recording in memory until stop. The CLI also journals it to disk while it records (`<out>.dcast.journal`, recovered by `domcast repair`); a killed recorder's Chrome is ended by a watchdog.

## Engine notes (verified against Chrome 158)

- **`DOM.childNodeInserted` does not carry subtrees.** An inserted element arrives with `childNodeCount > 0` and no `children`. The engine calls `DOM.requestChildNodes` (depth 100) so the agent reports changes inside it; the content itself is read by the subtree read. The same holds for `DOM.shadowRootPushed`.
- **`DOM.getDocument` renumbers every node** (ids are monotonic across calls). Events already in flight then carry the old numbering; re-calling it on every read cascades into ever more full reads. It is called once per document.
- **`el.style.x = …` reports no attribute change**, only `DOM.inlineStyleInvalidated`.
- **`CSS.getStyleSheetText` is stale after CSSOM edits.** After `sheet.insertRule(...)` on an inline `<style>`, or on a constructed sheet, `CSS.styleSheetChanged` fires but `getStyleSheetText` still returns the original text. Production CSS-in-JS (styled-components, emotion) inserts every rule this way. So on `styleSheetAdded`/`styleSheetChanged`/`adoptedStyleSheetsModified` the engine re-reads `cssRules` of the owner node or the adopting document/shadow root, resolved with `DOM.resolveNode({..., executionContextId: <isolated world>})`. Reads are coalesced per sheet: one in flight, one re-read queued.
- **Isolated-world bindings are invisible to the page.** `Runtime.addBinding({name, executionContextName:"domcast"})` plus `addScriptToEvaluateOnNewDocument({worldName:"domcast"})` exposes the binding only in that world. In the main world `typeof __dcIx === "undefined"`. Its `Runtime.executionContextCreated` has `name:"domcast"`, which gives the context id used for node resolution.
- **`DOM.enable({includeWhitespace:"all"})` is required.** The default omits whitespace-only text nodes, which changes inline layout on replay.
- **`documentUpdated` fires more than once per navigation.** Each re-`getDocument` renumbers `nodeId`s. The engine compares the document's `backendNodeId` so a re-snapshot of the same document is a refresh keyframe, not a new page.
- **`DOM.getDocument` must be called before DOM events flow.** After `documentUpdated`, nothing is reported until it is called again.
- **`--headless=new` accepts one startup URL.** Open more tabs with `Target.createTarget`.
- **Nested sandboxes.** Inside another sandbox (CI containers, agent sandboxes) Chrome's own sandbox may fail to start ("Failed to initialize sandbox"). Set `CHROME_NO_SANDBOX=1`. `DOMCAST_CDP_DEBUG=1` logs CDP traffic and socket closes to stderr.

## Attaching to an existing browser

`RecordOpts { cdp_endpoint: Some("9222" | "http://…" | "ws://…"), target: Some(id | url/title substring), .. }`.

- With `/json/list`, the chosen page is attached directly. The default is the first real page; Chrome lists the most recently active first.
- A browser-level `ws://…/devtools/browser/…` endpoint attaches with `Target.attachToTarget({flatten:true})`. A tab is created only if the browser has no page at all.
- Nothing is navigated unless `url` is set.
- When attaching, the CLI sets `emulate: false` unless `--viewport`, `--dpr` or `--color-scheme` is given. The user's tab keeps its real size, and the recorded viewport is measured.
- `stop()` closes only the CDP connection. The browser and tab stay open, and the session-scoped scripts, bindings and overrides go away with it.
