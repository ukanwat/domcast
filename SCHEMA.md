# `.dcast` v1 Wire Format & Interface Contract

**Single Source of Truth** shared by all Rust crates (`domcast-format`, `domcast-opt`, `domcast-cdp`, `domcast-cli`) and TypeScript packages (`@domcast/capture`, `@domcast/player`, `@domcast/extension`, `@domcast/remotion`, `@domcast/playwright`, `@domcast/react`).

Any change to this contract requires updating BOTH Rust and TypeScript codecs and passing round-trip tests.

---

## 1. Binary Container Layout

Little-endian binary framing:

| Offset | Size | Type | Description |
|---:|---:|---|---|
| `0` | `8` | `[u8; 8]` | Magic + version: `b"DCAST\x01\x00\x00"` (`[0x44, 0x43, 0x41, 0x53, 0x54, 0x01, 0x00, 0x00]`) |
| `8` | `4` | `u32 LE` | `meta_len`: exact byte length of the gzip-compressed UTF-8 JSON payload immediately following the 16-byte header |
| `12` | `4` | `u32 LE` | `flags`: bit `0` (`0x01`) = `has_audio`, bit `1` (`0x02`) = `has_trace`, bit `2` (`0x04`) = `sanitized` (MUST be `1` on published files), bits `3..31` = reserved `0` |
| `16` | `meta_len` | `bytes` | Standard RFC 1952 gzip stream inflating to UTF-8 JSON (`DcastDocument`) |
| `16 + meta_len` | `rest` | `bytes` | Concatenated raw binary asset pack referenced by `assets[hash].off` + `assets[hash].len` |

### Decoding in Browser (Zero Dependencies)
```ts
const view = new DataView(buf);
// verify magic "DCAST\x01\x00\x00"
const metaLen = view.getUint32(8, true);
const flags = view.getUint32(12, true);
const gzSlice = new Uint8Array(buf, 16, metaLen);
const jsonText = await new Response(
  new Blob([gzSlice]).stream().pipeThrough(new DecompressionStream("gzip"))
).text();
const doc: DcastDocument = JSON.parse(jsonText);
const assetPack = new Uint8Array(buf, 16 + metaLen);
```

---

## 2. Top-Level JSON Payload (`DcastDocument`)

```ts
export interface DcastDocument {
  v: 1;
  meta: DcastMeta;
  /** Asset table keyed by 16-hex-char lowercase SHA-256 prefix (64-bit collision-safe for single archive; full 64-hex also valid). */
  assets: Record<string, AssetEntry>;
  /** Optional audio tracks referencing keys in `assets`. Empty/omitted when silent. */
  audio?: AudioTrack[];
  /** Monotonically non-decreasing events sorted by timestamp `t` (ms from 0). */
  events: DcastEvent[];
}

export interface DcastMeta {
  createdAt: string;           // ISO-8601 UTC timestamp
  generator: string;           // e.g. "domcast/1.0.0"
  title: string;
  url: string;
  viewport: { w: number; h: number; dpr: number };
  colorScheme: "light" | "dark";
  durationMs: number;
  pages: Array<{ t: number; url: string; title: string; epoch: number }>;
  markers?: Array<{ t: number; name: string; label?: string; targetId?: number; data?: unknown }>;
}

export interface AssetEntry {
  off: number;                 // byte offset inside raw binary asset pack
  len: number;                 // byte length inside raw binary asset pack
  mime: string;                // e.g. "image/webp", "font/woff2", "audio/ogg; codecs=opus", "image/svg+xml"
  origUrl?: string;            // optional provenance (stripped if --strip-provenance)
  enc?: "gzip";                // content encoding of the stored bytes (absent = identity); off/len are of the stored bytes
}

export interface AudioTrack {
  id: string;
  asset: string;               // key in `assets`
  startMs: number;             // timeline start offset
  offsetMs?: number;           // trim offset inside audio blob
  gain?: number;               // default 1.0
  kind: "mic" | "tab" | "narration";
}
```

### `Locator` (optional, on `ptr` clicks)

```ts
export interface Locator {
  role: string;      // accessibility role of the target (nearest non-generic node), e.g. "button"
  name: string;      // accessible name, e.g. "Sign in"
  label?: string;    // aria-label / placeholder
  text?: string;     // visible text when it differs from the name
  testId?: string;   // data-testid / data-test-id / data-test
  css: string;       // short unique CSS path
}
```

### Asset encoding
- An asset's key is the hash of its **raw** bytes; dedup, `HAVE` and redaction work on raw bytes.
- Writers store text-like assets gzip-encoded (`enc: "gzip"`): every mime `text/*`, `*+xml` (e.g. `image/svg+xml`), `*+json`, `application/json`, `application/javascript`, `application/xml`, `application/wasm`. The mime decides, with no size threshold. Already-compressed formats (WebP, PNG, JPEG, WOFF2, video, audio) stay identity.
- Readers decode by `enc` (unknown encoding = error). Files without `enc` are identity, so older files stay valid.
- Streams send the same encoded bytes in `ASSET` frames with `enc` in the chunk header.
- `verify` checks that each asset's decoded bytes hash to its key (`ASSET_HASH_MISMATCH`).

### Asset closure
- A file holds exactly the closure of what its timeline references: the asset keys named anywhere in the document (events, audio, annotations, metadata) plus, transitively, the keys named inside referenced text assets (a stylesheet's `url()`s). Writers drop any other asset (`DcastArchive::encode` does; the mirror of `verify`'s dangling-reference checks). Readers need nothing new: older files with extra assets stay valid, and any decode/encode drops the extras.
- `data:` URLs are self-contained and writers keep them inline: packed one by one, many small images (e.g. a stylesheet's SVG icons) lose the context they share under one gzip stream. `domcast opt` packs them as assets only when that makes the file smaller (e.g. one image repeated across keyframes).

### Asset URL Protocol
- Every external asset reference inside serialized DOM attributes (`src`, `poster`, `href` on SVG `<use>`/`<image>`) and CSS (`url(...)`) MUST be rewritten to:
  `dcast://a/<asset_hash>`
- **Hard Structural Invariant:** After capture/optimization, **0** `http://` or `https://` asset subresource URLs may remain in CSS `url(...)`, `<img src>`, `<source src>`, `<link rel="stylesheet">`, or SVG `<image>`/`<use>`. (Hyperlink `<a href="https://...">` is preserved for link clicking/copying, NOT fetched.)

---

## 3. Compact DOM Node & Stylesheet Schema

```ts
export type DomNode =
  | [id: number, tag: "#d", name: string]                                            // Doctype
  | [id: number, tag: "#t", text: string]                                            // Text node
  | [id: number, tag: "#c", text: string]                                            // Comment (optional/prunable)
  | [id: number, tag: "#s", mode: "open" | "closed", sheets?: number[], children?: DomNode[]] // ShadowRoot
  | [id: number, tag: "#f", frame: FrameSnapshot]                                    // Embedded iframe document
  | [id: number, tag: string, attrs?: Record<string, string>, children?: DomNode[], ns?: "svg" | "math"]; // Element

export interface StyleSheetRecord {
  id: number;                  // unique sheet ID within epoch
  css: string;                 // CSS text (with dcast://a/<hash> URLs and .dc-hover/.dc-focus/.dc-active rules); stored as a text/css asset reference, §3.1
  media?: string;
  disabled?: boolean;
  adopted?: boolean;           // true if constructable adoptedStyleSheet
}

export interface InputState {
  id: number;
  val?: string;                // masked to "••••" for input[type=password]
  chk?: boolean;
  sel?: number;
}

export interface TopLayerState {
  id: number;
  kind: "dialog-modal" | "popover";
}

export interface FrameSnapshot {
  url: string;
  title: string;
  vp: { w: number; h: number; dpr: number };
  colorScheme?: "light" | "dark";
  scroll: [number, number];    // [scrollX, scrollY]
  sheets: StyleSheetRecord[];
  adoptedSheets?: number[];    // ordered sheet IDs for document.adoptedStyleSheets
  tree: DomNode;               // root document container: [0, "#doc", {}, [doctype, html]]
  inputs?: InputState[];
  topLayer?: TopLayerState[];
  scrollbar?: number;          // vertical scrollbar gutter (CSS px) the recorded layout reserved; 0 = none (overlay/hidden)
  scrollbars?: "hidden" | "overlay" | { gutter: number }; // the recorded browser's scrollbars, for EVERY scroller (§3.2)
  opaque?: number[];           // node ids whose content is pixels, not DOM (canvas, video without a fetchable src)
}
```

### 3.1 Stylesheet text is a `text/css` asset

Every stylesheet text value is stored as an asset with mime `text/css` (its UTF-8 bytes, keyed by hash like any asset), and the value is exactly `dcast://a/<hash>`. One rule, no size threshold, in files and streams alike. The values are:

- a sheet record's `css` (§3);
- a `css` event's `css` (§4);
- the text of a `<style>` element: its `#t` children in a keyframe tree and in `mut` adds, and `mut` `txt` updates of those text nodes.

A `css` event's `rule` (one rule inserted into a sheet) is an edit of a sheet, not a sheet's text, and stays inline. An empty text stays `""`. A value that is not exactly `dcast://a/<hash>` is literal CSS text (files written before this rule stay valid).

Readers resolve a reference to the asset's text before applying it. Writers store the text, so the same stylesheet costs its bytes once per file (and once per viewer cache for streams, which already skip assets a viewer has). The Rust codec does both: `DcastArchive::encode` stores the text as assets and `decode` resolves it, so in memory (`domcast-opt`, `verify`, `patch`) stylesheet text is inline and every tool sees and rewrites it as text. Assets referenced only as stylesheet text leave the in-memory archive and are re-made on encode, so an edited or redacted text never leaves its old bytes in the file.

`verify` reports a reference whose asset is missing or not UTF-8 (`DANGLING_STYLESHEET_TEXT`).

### 3.2 Scrollbars

A scrollbar narrows its scroller's content, so text rewraps and everything inside moves. A replay must draw scrollbars as the recorded browser did, on every scroller, or positions (and clicks) differ. The recorder states the cause, not just a width:
- `"hidden"`: the browser drew none whatever the page's scrollbar styles (headless Chrome with `--hide-scrollbars`, which the recorder knows when it launched the browser). Replays hide every scrollbar, overriding the page's scrollbar styles, in shadow trees too.
- `"overlay"`: scrollers take no room unless the page styles their scrollbars. Replays use zero-width scrollbars at the lowest priority (`:where(*)`), so the page's own scrollbar styles still apply.
- `{gutter: N}`: classic scrollbars of N px, again at the lowest priority. Chromium and WebKit only; Firefox cannot set a pixel width.

`scrollbar` (the root's gutter width) stays for older readers. A recording with only `scrollbar: 0` replays as `"hidden"` (the earlier behaviour).

---

## 4. Event Tuples (`DcastEvent`)

Every event is `[t_ms: number, code: string, payload: object]`:

| Code | Payload | Description |
|---|---|---|
| `"kf"` | `{ epoch: number, frame: FrameSnapshot }` | Full keyframe (`t=0`, every full-page `nav`, and periodic ~5s / ~500 mutations for `<30ms` backward seek). State outside the tree is re-stated at the same `t` right after it: element scroll offsets (`scr`), the latest frame of every canvas (`can`) and the focus (`ptr` with `focus`/`fv`), so a seek never depends on events before the keyframe |
| `"mut"` | `{ epoch: number, add?: Array<{ p: number, prev?: number | null, n: DomNode }>, rem?: number[], txt?: Array<[number, string]>, attr?: Array<[number, string, string | null]>, top?: TopLayerState[] }` | rAF-coalesced DOM mutation batch (`p` = parent nodeId, `prev` = previousSibling nodeId or `null` for first child) |
| `"css"` | `{ epoch: number, op: "add" \| "replace" \| "insert" \| "delete" \| "adopted", sheetId?: number, css?: string, idx?: number, rule?: string, ownerId?: number, sheetIds?: number[] }` | Live CSSOM / `adoptedStyleSheets` update |
| `"inp"` | `{ epoch: number, id: number, val?: string, chk?: boolean, sel?: number }` | Form element value/checked/selectedIndex update |
| `"scr"` | `{ epoch: number, id: number, x: number, y: number }` | Scroll (`id = 0` for window) |
| `"ptr"` | `{ epoch: number, k: "m" \| "d" \| "u" \| "c", x: number, y: number, id?: number, tx?: number, ty?: number, sel?: string, label?: string, hover?: number[], focus?: number, fv?: boolean, loc?: Locator }` | Pointer move/down/up/click + hover/focus node IDs. `x`/`y` are raw viewport CSS px; `id` is the target node and `tx`/`ty` (0..1) the pointer offset within that node's border box, so a player can re-derive the cursor after edits reflow the layout (optional; older files omit them). `id` is the event's own target (keyboard-activated clicks carry the target's centre as `x`/`y`). `fv` = the focused element matches `:focus-visible` (absent = not visible); a blur is a `ptr` without `focus` |
| `"sel"` | `{ epoch: number, aId: number, aOff: number, fId: number, fOff: number }` | Text selection range |
| `"vp"` | `{ w: number, h: number, dpr: number }` | Viewport resize |
| `"can"` | `{ epoch: number, id: number, asset: string, w: number, h: number }` | Canvas/video bitmap WebP snapshot |
| `"media"` | `{ epoch: number, id: number, k: "play" \| "pause" \| "seeked" \| "rate" \| "vol" \| "ended" \| "time", ct: number, p: boolean, r?: number, vol?: number, muted?: boolean }` | Playback state of a `<video>`/`<audio>` whose bytes are packed (see §4.2) |
| `"nav"` | `{ epoch: number, url: string, title: string, kind: "load" \| "spa" }` | Navigation event (`load` is followed immediately by a `"kf"` in the new `epoch`) |
| `"log"` | `{ lvl: "log" \| "info" \| "warn" \| "error", text: string }` | Optional console message (`--trace`) |
| `"net"` | `{ method: string, url: string, status: number, durMs: number, reqBytes?: number, resBytes?: number, reqBody?: string, resBody?: string }` | Optional redacted network entry (`--trace`) |
| `"mark"` | `{ name: string, label?: string, id?: number, sel?: string, data?: unknown }` | Named chapter/step marker (zero visual opinion) |

### 4.2 Synced media (`media`)

A `<video>`/`<audio>` with a fetchable source keeps its `src` (packed as `dcast://a/<hash>`). Its playback is described by `media` events:

- Every event carries the **full state**: `ct` = `currentTime` (s), `p` = `paused`, `r` = `playbackRate` (default 1), `vol`, `muted`. `k` is only the reason it was sampled (`time` = periodic/keyframe sample).
- The state at timeline time `t'` is the latest event `(t, state)` with `t <= t'`. Position = `ct` when `p`, else `ct + (t' - t) / 1000 * r`.
- Recorders emit a `k: "time"` sample per media element right after every `kf` (so seeks and stream joins need no earlier events) and on every play/pause/seeked/ratechange/volumechange/ended. While paused, `ct` should be the media time of the **presented** frame (`requestVideoFrameCallback` `mediaTime`): just after `pause()` the shown frame can be one frame ahead of `currentTime`.
- Players set the element's position exactly when paused. While playing they let it run and correct only drift above ~0.3 s.

---

## 5. Sanitizer Allowlist / Denylist Contract (Enforced in Rust AND JS Player)

Both `domcast-format::sanitize` (Rust) and `@domcast/player` (JS) MUST enforce identically:
- **Forbidden element tags (dropped with subtree):** `script`, `noscript`, `object`, `embed`, `applet`, `base`, `frame`, `frameset`
- **Forbidden `<meta>`:** any `<meta>` with `http-equiv` matching `refresh` or `content-security-policy` (case-insensitive)
- **Forbidden attributes:** any attribute starting with `on` (e.g., `onclick`, `onerror`, `onload`), `srcdoc` on `<iframe>`
- **Forbidden URI schemes** in `href`, `src`, `xlink:href`, `action`, `formaction`, `poster`, `data`, CSS `url(...)`: `javascript:`, `vbscript:`, `data:text/html`
- **Iframe replay sandbox:** `<iframe sandbox="allow-same-origin">` (NEVER `allow-scripts`), with injected `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline' blob: data:; img-src blob: data:; font-src blob: data:; media-src blob: data:;">`.

---

## 6. Exit Codes & JSON Error Contract (CLI)

- `0`: Success
- `2`: Invalid CLI arguments, selector syntax, or timestamp range
- `3`: File, node ID, or selector not found
- `4`: Output already exists (pass `--force` or `--in-place`)
- `5`: Browser / CDP connection failure or timeout (retryable)
- `6`: Policy gate failed (e.g. `--verify-no-pii` or `domcast verify` invariant failed)
