# domcast design

domcast is an open format for recording the web (`.dcast`), a Rust toolchain that records and
edits it, and a small JS player. This page is the design: what domcast owns, how a recording is
made and played, and what it promises. The byte-level format is [SCHEMA.md](SCHEMA.md), the
commands are [CLI-AND-API.md](CLI-AND-API.md), the experimental live streaming (not part of v1) is
[STREAM.md](STREAM.md), and the
five parts and their invariants are on one page in [ARCHITECTURE.md](ARCHITECTURE.md).

## 1. Primitives, not workflows

domcast ships general operations on one file format and leaves presentation and workflow to
whoever uses them (a person, a script, an agent).

- **Inside domcast:** what needs the format or the browser engine. Record (`rec`, `start`/`mark`/`stop`),
  read (`inspect`, `diff`, `search`), change (`patch`, `edit`, `concat`, `opt`, `annotate`),
  export (`export` to HTML, MP4/WebM/GIF, Markdown, or one frozen moment), check (`verify`),
  and watch (`play`, the player). Live streaming (`rec --stream`, `live`) is experimental, off
  unless opted into, and not part of the v1 feature set.
- **Outside domcast:** window chrome, backdrops, zooms, tooltips, tour logic, titles, music,
  layouts. The player exposes what those need (`seek`, `rect`, `cursor`, `injectCSS`, `onFrame`,
  `search`, events), and `examples/` has a few pages built only on that API.

If a use case can be done with the existing commands, it's an example or a skill recipe, not a
new command.

## 2. The file

A `.dcast` is one binary file: a 16-byte header, a gzip section holding one JSON document
(meta, asset table, events, optional annotations and audio tracks), then the raw asset bytes. The
JSON is the only data model. It is stored as columns (SCHEMA §1.1), a lossless encoding in which a
keyframe costs only what changed since the one before; plain JSON is still read, and written with
`--json-timeline`. The browser does the gunzip (`DecompressionStream`); the column decoder is about
1.1 KB of the player.

- **Events** are `[t_ms, code, payload]`. A keyframe (`kf`) holds the full state of the page
  (DOM tree, stylesheets, form values, scroll, top layer). Other events are the changes between
  states: `mut` (DOM), `css`, `inp`, `scr`, `ptr`, `sel`, `vp`, `nav`, `media`, `tile`, `can`,
  optional `log`/`net` (`--trace`) and `mark`. Keyframes come at t=0, on every document load and
  periodically, so a seek replays a bounded number of changes.
- **Assets** are content-addressed bytes (images, fonts, stylesheet text, media, tile frames),
  referenced as `dcast://a/<hash>` and turned into `blob:` URLs at playback. Nothing in a recording
  points outside it.
- **Node ids** are allocated by the recorder in document order, so the same page gives the same
  ids whichever host recorded it (CLI, Playwright, extension).
- **Interaction state is state.** The file keeps the page's CSS as written and records the hover
  chain, focus and pressed element in `ptr`. The player maps `:hover`, `:active`, `:focus`,
  `:focus-visible`, `:focus-within` and `:defined` in selectors onto that recorded state.
- **Forward compatible.** v1 is frozen. Readers keep unknown event codes and unknown fields and
  write them back on every rewrite, so an older tool never erases a newer writer's data; a
  feature an old reader can't skip safely sets a must-understand header bit, and old readers
  refuse the file (SCHEMA §4.3).
- **Bounded decoding.** Every gzip member is checked against its declared size and a 64× ratio
  before it's inflated, asset ranges may not overlap, the whole file has one inflate cap
  (512 MiB by default), and DOM and JSON depth are capped, so a hostile file fails fast instead
  of eating memory (SCHEMA §1).

## 3. Recording: the engine is the source of truth

domcast records from outside the page, through the Chrome DevTools protocol, never by
serializing the DOM from page JavaScript.

- **DOM** comes from Chrome's DOM domain: one full read per document, then DOM events mark which
  subtrees changed and the engine re-reads just those. Events say *where*, reads say *what*. A
  heartbeat re-reads in chunks to catch what no event reports.
- **CSS** comes from the engine's stylesheet events, with the text read from each sheet's live
  rules (CSS-in-JS inserts rules without changing any source text). Constructable and adopted
  sheets, shadow roots (open and closed) and out-of-process iframes are covered.
- **Bytes** of images, fonts, stylesheets and media are the ones Chrome loaded
  (`Network.getResponseBody`). For a page that loaded before domcast attached, they come from the
  renderer, or from the browser's own loader and cache (it sends no cookies to other origins).
  Nothing is fetched outside the browser: a reference Chrome never loaded is dropped and reported
  as unresolved, and a file the page shows that Chrome cannot give again fails the recording
  (`lost_assets`).
- **Page JS** only reports interaction (pointer, scroll, input, focus, selection, resize) from an
  isolated world the page can't see or spoof.
- **Pixels** only where pixels are the only truth. A `<video>`/`<audio>` with a real file stores
  the file and plays it in sync. Canvas, WebGL and MSE/`blob:` video are recorded as per-element
  VP9 tiles cut from Chrome's compositor (builds without the `tiles` feature store WebP `can`
  bitmaps). DRM video gets a placeholder.
- **Self-check.** When a recording stops, domcast replays it and compares the result with the
  engine's final DOM (`self_check` in the output); `verify --live` does the same for any URL.

One recorder serves every host. `domcast-cdp` is a sans-IO engine; the CLI drives it over a
native WebSocket, and `@domcast/engine` (the same code in WebAssembly) drives it over a Playwright
CDP session or `chrome.debugger` in the extension.

## 4. Playing: a closed document

`@domcast/player` decodes the file, mounts the recording in an `<iframe sandbox="allow-same-origin">`
(never `allow-scripts`) with a `default-src 'none'` CSP, and applies events to it. Scripts from the
page never run and the replay makes no network requests; links are reported to the embedder
instead of navigating. The same renderer plays files and (experimental) live streams.

`player.min.js` is at most 17,408 B gzipped (a build gate: 16 KiB, and 1 KiB for the column decoder). Pixel tiles, synced media and
audio tracks, recorded animations and transitions, and state few pages have (a top layer,
`content-visibility: auto` boxes) live in `media.min.js`, which loads only for recordings that
use them.

## 5. Security and privacy

- **Untrusted files are safe to open.** Rust (`domcast-format`) and JS both sanitize on load:
  scripts, `on*` attributes, `javascript:` URLs, refresh/CSP `<meta>` and the rest of the
  SCHEMA §5 list are dropped, and decoding is bounded (§2).
- **Capture-time hygiene.** Password, credit-card and one-time-code inputs are masked by the
  engine, for files and streams alike. `--trace` strips authorization and cookie headers. A
  launched Chrome runs `--incognito`.
- **Redaction is a file operation.** `patch` rewrites the recording at every moment (selector
  rules follow the page's state; text rules cover every field, trace and URL), and
  `--verify-no-pii` fails if anything that looks like an email, JWT, API key or card number is
  left. `rec --redact` applies the same rules to the file at stop, to the journal, and to a stream
  as each event is sent.
- **Live streams (experimental) need a token**, always, and accept browser connections only from their own host
  or an allowed origin.

## 6. Known limits

- Recording needs Chromium (Chrome, Chromium, Edge, Brave, or anything that exposes CDP).
- DRM-protected video can't be captured.
- Canvas/WebGL inside cross-origin (out-of-process) iframes isn't captured as tiles and replays
  blank. Parts of a tile covered by other content are baked into it.
- The audio of MSE/`blob:` video isn't recorded (only its pixels are tiled).
- A replay is a document, not the app: page scripts don't run.
- Only what the page loaded is in the file.
- A `.dcast` isn't always smaller than a video of the same thing. It grows with the page's own
  assets (images, fonts, CSS), not with length or resolution; see the README for measured examples.

## 7. Repository layout

```
crates/
  domcast-format/    .dcast codec, schema, sanitizer, state reconstruction, semantic diff, verify
  domcast-opt/       opt, patch/redact, edit, concat
  domcast-cdp/       the recording engine (sans-IO core + native CDP host), export rendering
  domcast-tiles/     pixel tiles: compositor capture encoded as per-element VP9
  domcast-stream/    live streaming (experimental): WebSocket server, late join, pacing, takeover
  domcast-cli/       the `domcast` binary
  domcast-viewer/    native viewer window (wry + tao), used by `domcast play`
  domcast-wasm/      domcast-format + domcast-opt in WebAssembly (@domcast/core)
  domcast-cdp-wasm/  the recording engine in WebAssembly (@domcast/engine)
packages/
  player/            @domcast/player: <domcast-player>, createPlayer, extras, live (experimental)
  core/              @domcast/core
  engine/            @domcast/engine
  playwright/        @domcast/playwright: attachDomcast(page)
  react/             @domcast/react: useDomcast, <DomcastPlayer>
  remotion/          @domcast/remotion: <Domcast>
  extension/         Chrome extension (chrome.debugger + @domcast/engine)
  editor/            static trim/redact page on @domcast/core
skills/domcast/      the agent skill (compiled into the binary)
examples/            small pages built on the player API
site/                project page and docs (Astro + Starlight)
```
