# `domcast` — Overall System Design (v0.1 RFC)

> **One-line thesis:** An open, self-contained, script-free DOM recording format (`.dcast`) + Rust toolchain + ~12 KB headless player — the `asciinema` and `ffmpeg` of the web.

## 1. Core Philosophy: Strict Separation of Primitive vs Presentation

Existing tools fail in opposite directions:
- **Opinionated SaaS (`Supademo`, `Navattic`, `Arcade`, `Screen Studio`):** Bake tooltips, backgrounds, window frames, and cloud hosting into a closed product. The moment a developer, designer, or coding agent wants custom branding, scroll-driven storytelling, in-page state animations, or Remotion/`cinetic` composition, they hit a wall.
- **Raw analytics libraries (`rrweb`):** Capture DOM mutations for server-side session replay, leaving broken external fonts/CSS, no offline binary format, no audio, no file-level PII erasure, slow backward seeking, and no headless player/agent API.

**`domcast`'s boundary rule:**
- **Inside `domcast` (Pure Primitive):** Only what *requires* knowing the `.dcast` format or live DOM internals — capture, offline asset/font optimization, file-level DOM rewriting (`patch`/`redact`), deterministic headless playback (`seek`, `getElementRect`, `injectCSS`, `onFrame`, `search`), agent inspection (`summary`/`dom`/`diff`/`to-test`), and deterministic export (`bundle` HTML, `render` MP4, `guide` Markdown).
- **Outside `domcast` (100% User-Owned Presentation):** Window chrome, gradient backdrops, 3D tilts, custom cursors, branded tooltips, branching tour logic, intros/outros, music mixing, Remotion/`cinetic`/React/Tailwind layouts. We ship 2 tiny, forkable starter skins (~100 lines each) built purely on our own headless API to prove zero lock-in.

---

## 2. The `.dcast` v1 Binary Container Format

### 2.1 Why a 2-Section Binary Container (Not ZIP, Not Raw JSON)
- **Raw JSON + base64:** Bloats binary assets (WebP/WOFF2/Opus) by ~33% and wastes CPU re-compressing already-compressed bytes.
- **ZIP archive:** Requires shipping a JS ZIP parser inside every embedded player.
- **`.dcast` v1 2-Section Container:**
  ```
  Offset   Size      Field
  0        8 bytes   Magic + version: "DCAST\x01\x00\x00"
  8        4 bytes   u32 LE: meta_len (byte length of gzipped JSON section)
  12       4 bytes   u32 LE: flags (bit 0: has_audio, bit 1: has_trace, reserved)
  16       meta_len  gzip-compressed UTF-8 JSON:
                       { v: 1, meta, assets, sheets, events }
  16+M     rest      Raw concatenated binary asset pack (WebP, WOFF2, Opus, PNG/SVG)
  ```
- **Why this wins:**
  1. **Zero JS decompression dependencies:** Browser parses the 16-byte header in 8 lines of `DataView` and inflates the timeline natively with `DecompressionStream('gzip')` (0 bytes of library code!).
  2. **Zero-copy binary assets:** `assets` maps `sha256_short -> { off, len, mime }`. At load time, `new Blob([buf.subarray(base + off, base + off + len)], { type: mime })` creates instant `blob:` URLs with zero base64 inflation and zero re-compression.
  3. **Streaming-ready:** Header + timeline sit at the front of the file; an HTTP Range client can begin rendering before large optional audio/canvas blobs finish downloading.
  4. **Trivial Rust codec:** ~50 lines of safe Rust (`flate2` + `serde_json` + byte slices).

### 2.2 Compact DOM & Stylesheet Representation
- **Monotonic node IDs:** Every DOM node gets a `u32` ID unique within its navigation epoch.
- **Tuple node encoding** (compact JSON, minimal key overhead):
  - Element: `[id, "div", { class: "card", ... }?, [children]?]`
  - Text: `[id, "#t", "Hello world"]`
  - ShadowRoot: `[id, "#s", "open", [adoptedSheetIds]?, [children]?]`
  - Doctype: `[id, "#d", "html"]`
  - Document/Iframe: `[id, "#f", { url, sheets, tree }]`
- **First-class Stylesheet Table (`sheets`):**
  - Captures `<link rel="stylesheet">`, `<style>`, AND constructable `document.adoptedStyleSheets` / `shadowRoot.adoptedStyleSheets` by reading live `CSSStyleSheet.cssRules` (fixing `rrweb`'s #1 unstyled-page failure on Tailwind v4, Lit, styled-components, Emotion).
  - All CSS `url(...)` references (resolved relative to each stylesheet's `href`, not `location.href`) and `<img src>` / active `currentSrc` are rewritten to `dcast://a/<hash>`. At playback time, `dcast://a/<hash>` resolves to local `blob:` URLs in memory — **zero external network calls, immune to link rot & CORS forever.**
  - **Pseudo-state preservation:** the file keeps the page's CSS as written and records the interaction state (hover chain, focus, pressed element) in `ptr`. The player maps `:hover`, `:active`, `:focus`, `:focus-visible`, `:focus-within` and `:defined` in selectors onto that recorded state when it loads a sheet (SCHEMA §5). This is done at replay, not at capture or in `opt`: the file stays the page's real CSS (state, not a player-specific rewrite), streams get it with no extra pass, and there is one mechanism.

### 2.3 Minimal Orthogonal Event Set (13 Event Types)
Every event is a compact tuple `[t_ms, code, payload]`:
1. `kf` — **Full Keyframe** (`url`, `title`, `vp`, `scroll`, `sheets`, `tree`, `inputs`, `epoch`). Emitted at `t=0`, on every full-page `nav`, and periodically (~every 5s or 500 mutations) for **O(1) <30 ms random seeking**.
2. `mut` — **DOM Mutation Batch** (coalesced per `requestAnimationFrame`: `{ add, rem, txt, attr }`). Prevents React/Vue re-renders from emitting hundreds of tiny events.
3. `css` — **CSSOM / `adoptedStyleSheets` Delta** (`insertRule`, `deleteRule`, `replace`, `adopted`).
4. `inp` — **Live Form State** (`nodeId`, `val` | `chk` | `sel` — DOM attributes don't reflect live `.value`!).
5. `scr` — **Scroll** (`nodeId` (`0` = window), `x`, `y`, rAF-throttled).
6. `ptr` — **Pointer** (`kind`: `m`|`d`|`u`|`c`, `x`, `y`, `targetId`, `sel?`, `label?`, `hoverIds?`). Moves rAF-throttled; clicks always exact with element selector + accessible label.
7. `sel` — **Text Selection** (`anchorId`, `anchorOff`, `focusId`, `focusOff`).
8. `vp` — **Viewport Resize** (`w`, `h`, `dpr`).
9. `can` — **Canvas / Video Frame** (`nodeId`, `assetHash` — sparse diff-skipped WebP snapshot so charts/maps/WebGL never render blank).
10. `nav` — **Navigation** (`url`, `title`, `kind`: `load` | `spa`).
11. `log` — **Optional Console** (`lvl`, `text`) — only when `--trace` is enabled.
12. `net` — **Optional Network** (`method`, `url`, `status`, `durMs`, `reqBytes`, `resBytes`, optional redacted body) — only when `--trace` is enabled; `Authorization`/`Cookie`/`Set-Cookie` stripped by default.
13. `mark` — **Metadata Marker** (`name`, `label?`, `targetId?`, `data?`) — zero visual opinion, usable for chapters or step tours.

---

## 3. Capture Architecture (Engine-First: Eliminating `rrweb` Bug Classes by Construction)

`rrweb` plays whack-a-mole because it runs inside unprivileged page JS trying to guess what the browser rendered (hitting CORS `SecurityError`, missing closed Shadow DOM, monkey-patching `insertRule`, and guessing loaded fonts/images).

`domcast` captures **from the Blink engine layer first**, with a tiny thin in-page script only for user interaction events (pointer, scroll, live form values, selection):
1. **Rust CLI over raw CDP WebSockets (`domcast rec` / `start` / `stop` — Primary Engine Capture):**
   - Attaches to Chrome / Chromium / BrowserOS / Playwright (`--cdp 9222` or launches clean Chrome).
   - **Actual loaded bytes (`Network` + `Page.getResourceTree`):** Intercepts the exact CSS, WOFF2 fonts, SVGs, and images Chrome actually fetched to paint the page (inheriting session cookies — CORS & missing-font bugs *cannot* happen).
   - **Engine stylesheet truth (`CSS.styleSheetAdded` + `CSS.getStyleSheetText`):** Blink hands us every `<link>`, `<style>`, `adoptedStyleSheets`, `insertRule`, and closed Shadow DOM stylesheet in exact cascade order — zero JS monkey-patching.
   - **Engine DOM piercing (`DOM.getDocument({ pierce: true })`):** Pierces open & closed Shadow DOM + iframes natively, and `Page.addScriptToEvaluateOnNewDocument` preserves capture seamlessly across full-page reloads & cross-origin navigations.
2. **Chrome MV3 Extension (`packages/extension`):**
   - A thin shell around the same engine: popup Record/Stop, `chrome.debugger` as the CDP transport into `domcast-cdp` compiled to WebAssembly (`crates/domcast-cdp-wasm`, `@domcast/engine`). One recording path: the extension, the CLI and `@domcast/playwright` run the same recorder, so a recording of the same page has the same content whichever entry point made it.
   - Stop downloads the `.dcast` and opens it in the standalone editor (`packages/editor`: trim/redact with `@domcast/core`, preview with `@domcast/player`).

---

## 4. Rust Core Engine & CLI (`crates/domcast`)

Single native ~3–5 MB Rust binary (`rustc` 1.96+ verified locally, zero Node/Playwright runtime required):

| Command | Purpose | Why Rust / File-Level |
|---|---|---|
| `domcast record [url \| --cdp ws://...]` | Record live browser session (multi-page) to `.dcast` | Raw CDP WebSockets + async asset fetching |
| `domcast optimize in.dcast -o out.dcast` | SHA-256 asset dedup, WebP raster transcode, unused `@font-face` stripping, **native font subsetting** to exact recorded Unicode codepoints (`subsetter`/`allsorts`) | Shrinks 3 MB web fonts → ~30–60 KB in milliseconds |
| `domcast patch in.dcast -o out.dcast ...` | **One general non-opinionated DOM-transform primitive:** target by CSS selector, `nodeId`, regex, or time range (`t1..t2`) with `replace`, `redact`, `remove`, `set` | **Security:** permanently wipes PII/secrets from every keyframe, mutation, input, and network/console payload *before* publishing |
| `domcast trim / speed / concat` | Non-destructive timeline slicing, dead-pause removal, multi-recording/multi-tab stitching | Zero pixel re-encoding |
| `domcast bundle in.dcast -o demo.html` | Pack `.dcast` + minified ~12 KB player (+ optional custom HTML wrapper) into one offline `.html` file | Drop on GitHub Pages, S3, email, or `utkarshkanwat.com` |
| `domcast render wrapper.html -o out.mp4` | Drive headless Chrome frame-by-frame (`seek(ms)` at exact 30/60fps) + pipe raw frames to `ffmpeg` (9.0.2 verified locally) | Deterministic studio-grade 4K/60fps MP4 of *any* user-customized wrapper/Remotion scene |
| `domcast guide in.dcast -o guide.md` | Render element-cropped PNGs around recorded clicks + emit Markdown/HTML step-by-step SOP | Replaces manual Scribe/Tango screenshot docs |
| `domcast summary / dom / diff / to-test` | **Agent protocol:** ~500-token timeline summary, exact HTML+CSS at `--at 4.2s`, semantic DOM diff `t1..t2`, and runnable Playwright test generator | Lets Claude Code / Codex / Cursor read & debug UI recordings natively |

---

## 5. Headless Player API (`packages/player`, Target ≤16 KB Gzipped, Zero Deps)

```ts
const player = await createDomcastPlayer(container, {
  src: "demo.dcast", // ArrayBuffer | URL | Blob
});

// 1. Deterministic Playback & External Driver Control (Remotion / cinetic / scroll / tours)
await player.seek(4200);               // O(1) nearest keyframe + delta replay + CSS animation sync
player.play();                         // Wall-clock playback (synced with optional Opus audio)
player.pause();
await player.playUntil(8500);          // Guided click-through step transitions
player.setRate(1.5);

// 2. Live Spatial Queries (100% Custom Overlays, Zoom, Tooltips, Cursor Followers)
const rect = player.getElementRect("#create-btn"); // { x, y, w, h, visible } in viewport coords
const cursor = player.getCursor();                 // { x, y, down, targetId, selector }

// 3. In-Page Styling & State Animation Hooks (Script-Free, Safe)
player.injectCSS(`.card[data-active] { transition: transform 300ms ease; transform: scale(1.04); }`);
player.onFrame((ms, doc) => { /* mutate classes/styles/text deterministically per frame */ });

// 4. Native DOM Superpowers
player.setCopyMode(true);              // Pause & highlight/copy real text/code straight off the page
const hits = player.search("webhook"); // [{ ms, nodeId, rect, snippet }] across ENTIRE timeline!

// 5. Event Stream & Metadata
player.on("click" | "navigate" | "marker" | "console" | "network", handler);
const meta = player.getMeta();         // duration, viewport, clicks[], chapters[], pages[]
```

**Deterministic CSS Animation Sync (critical for Remotion & 60fps MP4):**
When `seek(ms)` runs, the player tracks each element's animation start timestamp and sets `anim.currentTime = ms - animStartMs` across `doc.getAnimations()` (and pauses them when playback is paused), so both the recorded site's own CSS transitions *and* user-injected `injectCSS()` animations scrub frame-accurately.

---

## 6. Security Model (Zero-Trust Replay)

Untrusted `.dcast` files must be 100% safe to embed on any domain:
1. **Sanitize on capture/optimize AND re-sanitize on playback** (never trust an incoming `.dcast` file): strip `<script>`, `<noscript>`, `<object>`, `<embed>`, `<applet>`, `<base>`, `<meta http-equiv="refresh">`, all `on*` event attributes, `javascript:`/`vbscript:`/`data:text/html` URIs, and external SVG `<use>` references.
2. **Hard browser sandbox:** Playback mounts inside `<iframe sandbox="allow-same-origin">` (**never** `allow-scripts`, `allow-forms`, `allow-popups`, or `allow-top-navigation`).
3. **Strict CSP inside the iframe:**
   `default-src 'none'; style-src 'unsafe-inline' blob: data:; img-src blob: data:; font-src blob: data:; media-src blob: data:;`
   → Zero JS execution even under parser edge cases, and **zero outbound network requests** (no viewer tracking pixels).
4. **Capture-time secret hygiene:** `<input type="password">` is never recorded (masked at capture); `Authorization`/`Cookie`/`Set-Cookie` headers stripped from optional network traces by default.

---

## 7. Pre-Mortem: Top 6 Technical Failure Modes & Mitigations

| Failure Mode | Why It Happens | Concrete Mitigation |
|---|---|---|
| **1. Unstyled Shadow DOM / CSS-in-JS** | `adoptedStyleSheets` & `CSSStyleSheet.insertRule` aren't in DOM text | Read `cssRules` + `adoptedStyleSheets` across document & open shadow roots; hook `insertRule`/`deleteRule`/`replaceSync` |
| **2. Multi-MB font/image bloat** | Full WOFF2 families + 2× PNGs | Collect exact rendered Unicode codepoints across timeline → native Rust font subsetting + WebP transcode + SHA-256 dedup |
| **3. Broken relative CSS URLs & `@import`** | Resolving against `location.href` instead of sheet URL | Resolve against `sheet.href`; inline `@import` recursively; capture active `img.currentSrc` |
| **4. Missing hover/focus visual states** | Virtual cursor doesn't trigger browser `:hover` | The player maps `:hover`/`:focus`/`:active`/... in selectors → `.dc-*` classes driven by recorded pointer/focus state |
| **5. Blank `<canvas>` / `<video>` boxes** | Canvas pixels aren't DOM nodes | Real media bytes + `media` state events where there is a media file; otherwise per-element VP9 video tiles from the engine compositor, changed frames only (SCHEMA §4.1). Builds without the `tiles` feature record a canvas as WebP `can` bitmaps instead; keyframes re-state whichever is in use |
| **6. Slow backward scrubbing** | Replaying 10,000 mutations from `t=0` | Periodic full `kf` keyframes (every ~5s or 500 muts) → backward seek jumps to nearest prior `kf` and replays ≤500 small deltas (<30 ms) |
| **7. Broken SVG icons / `blob:` images / `srcset`** | `createElement` vs `createElementNS`, external `<use>` sprites, expired `blob:` URLs | Track explicit SVG/MathML namespaces; inline external `<use href>` sprites; capture rendered `img.currentSrc` and snapshot `blob:` images immediately |
| **8. Top-Layer `<dialog>`/`popover` & dark-mode/scrollbar reflow** | `open` attr alone misses Top Layer `::backdrop`; light/dark or scrollbar width mismatch shifts line wraps | Explicitly track & replay `showModal()`/`showPopover()`; record `{ w, h, dpr, colorScheme }` and lock `color-scheme` + scrollbar gutter inside replay iframe |

*(Every one of these 8 fidelity invariants is verified automatically in Step 1 via live Chrome screenshot vs `<domcast-player>` screenshot SSIM + pixel-diff %.)*

---

## 8. Repository Layout (`projects/domcast/`)

```
projects/domcast/
├── DESIGN.md                 # This RFC
├── Cargo.toml                # Rust workspace
├── crates/
│   ├── domcast-format/       # .dcast v1 binary codec, schema, sanitizer, DOM state reconstructor
│   ├── domcast-opt/          # SHA-256 dedup, WebP transcode, native Rust font subsetter, patch/redact/trim/concat
│   ├── domcast-cdp/          # The recording engine (transport-agnostic core) + native CDP host, frame-stepper for render/guide
│   ├── domcast-cdp-wasm/     # The engine compiled to WebAssembly behind a JS transport (@domcast/engine)
│   └── domcast-cli/          # `domcast` single binary (record, optimize, patch, bundle, render, guide, summary/dom/diff/to-test)
├── packages/
│   ├── engine/               # @domcast/engine: the CDP recording engine (WASM) for JS hosts
│   ├── playwright/           # attachDomcast(page): the engine over a Playwright CDPSession
│   ├── player/               # Zero-dep TS headless player (`createDomcastPlayer`, ≤16 KB gzip) + tiny `<domcast-player>` wrapper
│   ├── editor/               # Standalone static .dcast editor (trim/redact/export)
│   └── extension/            # Chrome MV3 extension: the engine over chrome.debugger; Stop opens the editor
├── examples/
│   ├── minimal-player/       # Forkable asciinema-style starter skin (~80 lines)
│   ├── guided-tour/          # Forkable Supademo-style click-through starter (~100 lines)
│   └── remotion-adapter/     # 20-line `<DomcastSequence>` Remotion integration
├── skills/
│   └── domcast/              # Broad in-repo SKILL.md + references/ recipes (installable via `npx skills add`)
└── bench/                    # Step 1 automated 5-live-site fidelity (SSIM/pixel diff) + size vs MP4 harness
```

---

## 9. Step 1 Acceptance Bar (Fail-Fast Gate Before Extension or Polish)

Build `domcast-format` + `domcast-cdp` (record) + `packages/player` (headless `seek` + `getElementRect` + `search` + `setCopyMode` + `injectCSS`) + `domcast-cli` (`record`, `optimize`, `bundle`, `summary`), and run `bench/` against **5 real live websites**:
1. **GitHub repo / PR page** (complex CSS, custom fonts, SVGs, syntax-highlighted code)
2. **Modern docs site** (MDN / Tailwind docs — CSS variables, code blocks, interactive tabs)
3. **Dynamic SPA** (modals, form inputs, client-side routing, CSS-in-JS)
4. **Shadow DOM + `adoptedStyleSheets` page** (proving we beat `rrweb`'s classic failure)
5. **Canvas / chart page** (proving WebP canvas fallback renders non-blank)

**Step 1 passes ONLY when:**
- **Structural fidelity invariants (zero-tolerance, no fragile subpixel AA chasing):** Across all 5 live sites on replay — **0** unresolved `http(s)://` URLs in DOM/CSS, **0** broken images (`img.naturalWidth === 0`), **0** missing loaded font faces (`document.fonts`), **0** CSP/console errors, plus visual side-by-side screenshot inspection confirming clean layout & styling.
- **Size win:** `.dcast` file size is **≥20×–100× smaller** than an equivalent 1080p H.264 `.mp4` of the same walkthrough.
- **Seek latency:** Random backward `seek(ms)` completes in **<30 ms**.
- **Security proof:** Poisoned HTML fixture (`<script>`, `onerror`, `javascript:`, `<svg onload>`, `<meta refresh>`) executes **0** scripts and makes **0** outbound requests during replay.
- **Multi-page proof:** Navigating across ≥2 full page loads records cleanly into one `.dcast` and replays seamlessly.
