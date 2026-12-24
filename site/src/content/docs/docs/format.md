---
title: The .dcast format
description: The v1 container, event types and sanitizer contract.
---

:::note
This page is [SCHEMA.md](https://github.com/ukanwat/domcast/blob/main/SCHEMA.md), copied in by `site/scripts/gen-docs.py`.
:::

**Single Source of Truth** shared by all Rust crates (`domcast-format`, `domcast-opt`, `domcast-cdp`, `domcast-cli`) and TypeScript packages (`@domcast/engine`, `@domcast/player`, `@domcast/extension`, `@domcast/remotion`, `@domcast/playwright`, `@domcast/react`).

Any change to this contract requires updating BOTH Rust and TypeScript codecs and passing round-trip tests.

---

## 1. Binary Container Layout

Little-endian binary framing:

| Offset | Size | Type | Description |
|---:|---:|---|---|
| `0` | `8` | `[u8; 8]` | Magic + version: `b"DCAST\x01\x00\x00"` (`[0x44, 0x43, 0x41, 0x53, 0x54, 0x01, 0x00, 0x00]`) |
| `8` | `4` | `u32 LE` | `meta_len`: exact byte length of the gzip-compressed document section immediately following the 16-byte header |
| `12` | `4` | `u32 LE` | `flags`: bit `0` (`0x01`) = `has_audio`, bit `1` (`0x02`) = `has_trace`, bit `2` (`0x04`) = `sanitized` (MUST be `1` on published files), bits `3..15` = reserved (writers write `0`, readers ignore them), bits `16..31` = **must-understand** features (bit `16` (`0x10000`) = `structured`, §1.1; no other is defined: a reader refuses a file with a must-understand bit it does not implement, `UNSUPPORTED_FEATURE`; see §4.3) |
| `16` | `meta_len` | `bytes` | The document: a standard RFC 1952 gzip stream inflating to its UTF-8 JSON (`DcastDocument`, §2), or, with the `structured` flag, to the columns that hold that JSON (§1.1) |
| `16 + meta_len` | `rest` | `bytes` | Concatenated raw binary asset pack referenced by `assets[hash].off` + `assets[hash].len` |

### Decode limits (readers MUST enforce)
A malformed or hostile file fails fast, in memory bounded by its own size plus the cap:
- **One inflate cap per file**, default 512 MiB: the JSON section and every `enc: "gzip"` asset together.
- **Every gzip member** (the JSON section, each gzip asset) is bounded: its trailer's `ISIZE` must be `≤ min(64 × its compressed size, what is left of the cap)` (real recordings inflate < 10×), checked before inflating, and inflation stops as soon as the stream produces more than `ISIZE` bytes. Otherwise the file is `INVALID_DCAST`.
- **Structured JSON** (§1.1): the JSON length the columns declare must be `≤ min(1,024 × the section's compressed size, what is left of the cap)`, and decoding stops as soon as it would produce more. The columns and the JSON both count against the file's cap. The ratio is higher than gzip's because a page that stays the same restates its keyframe in a few bytes.
- **Asset ranges** `[off, off + len)` lie inside the asset pack (`ASSET_OUT_OF_BOUNDS`) and no two non-empty ranges overlap (`ASSET_RANGE_OVERLAP`), checked before any asset is inflated.
- **DOM depth** `MAX_DOM_DEPTH` = 1,024 levels (a keyframe tree's root is level 1; each child, and a frame's tree, one more; a mutation's added node is one below its parent). Script can build deeper; writers clip instead of refusing: a node at the limit keeps no children (a frame there is left out), the element so cut carries `data-dc-clipped=""` (set by a `mut` `attr` change when a later add is left out), and the rest of the recording is kept. `verify` reports these as the warning `DOM_DEPTH_CLIPPED`. Readers ignore an add that would land deeper (or under itself).
- **JSON nesting** `MAX_JSON_DEPTH` = 64 + 2 × `MAX_DOM_DEPTH` arrays/objects (two per DOM level), checked in one pass before parsing (`JSON_TOO_DEEP`). At the limit, the tree walks after the parse need about 1 MiB of native stack, and WebAssembly in V8 handles about 1,700 levels; native readers parse on a growable stack.

Writers therefore emit one gzip member per section or asset, packed back to back, and write what would compress past 64× uncompressed (stored gzip blocks for the document section, no `enc` for an asset), and a document past the structured ratio as plain JSON, so a reader accepts everything a writer produces.

### Decoding in Browser (Zero Dependencies)
```ts
const view = new DataView(buf);
// verify magic "DCAST\x01\x00\x00"
const metaLen = view.getUint32(8, true);
const flags = view.getUint32(12, true);
const gzSlice = new Uint8Array(buf, 16, metaLen);
const section = new Uint8Array(await new Response(
  new Blob([gzSlice]).stream().pipeThrough(new DecompressionStream("gzip"))
).arrayBuffer());
if (flags >>> 17) throw new Error("UNSUPPORTED_FEATURE");
const jsonText = flags & 0x10000
  ? decodeTimeline(section, 512 * 1024 * 1024)   // §1.1; packages/player/src/timeline.ts, no imports, copy it
  : new TextDecoder().decode(section);
const doc: DcastDocument = JSON.parse(jsonText);
const assetPack = new Uint8Array(buf, 16 + metaLen);
```

`documentJson(bytes)` in `@domcast/player/extras` does this with the limits above.

### 1.1 Structured encoding (flag bit 16)

The document is JSON (§2); that is the only data model. This section defines a second way to store
its bytes. It is lossless: decoding gives exactly the JSON text the writer had, so everything
above the container is the same for both. It typically makes the section 70% smaller than gzip
alone on recordings of more than a few seconds. Readers read both. Writers write this one by
default and plain JSON on request (`--json-timeline`), or when the text is not compact JSON or
passes the limits above. Readers from before it (domcast 1.0) refuse such a file with `UNSUPPORTED_FEATURE`.

**Section** (after gunzip): `varint` JSON length in bytes, `varint` number of columns (≥ 2), each
column's length as a `varint`, then the columns' bytes back to back, ending with the section.

- `varint`: little-endian base 128, high bit = more, at most 8 bytes. `signed`: a varint `z` with value `z/2` if even, `-(z+1)/2` if odd.
- Column 0 is *text*: strings and numbers as they stand in the JSON (strings without their quotes, escapes as written), each followed by a `0` byte. Column 1 is *hash*: 8 raw bytes per asset hash.
- Every other column belongs to a (*context*, *role*) pair. They are numbered from 2 in the order the decoder first reads from them. A context is a name; it also holds a list of strings and one previous integer per number of decimals (0 at first).

**String** in a context, from its `str` column: varint `i`. `i ≥ 3`: the context's string number `i - 3`. Otherwise a new one, added to the context's list: `0` the next text, `1` the next hash as 16 hex digits, `2` `dcast://a/` and the next hash.

**Value** in a context `c`, from its `kind` column: varint `k`.

| `k` | Value |
|---:|---|
| `0`, `1`, `2` | `null`, `true`, `false` |
| `3` | a string in `c` |
| `4` | a number: the next text |
| `5` | a number: a big-endian IEEE single, one byte from each of the columns `f0`..`f3`, written as the shortest decimal that reads back as the same double. Only for magnitudes in [0.001, 10⁹) |
| `6` | an array: varint length `n` from `len`, then its values. Element `i`'s context is `c` followed by the digit `i` when `n ≤ 3`, else by `*` |
| `7` | a DOM node (below) |
| `8 + d`, `d ≤ 6` | a number with `d` decimals: signed difference, from `num`, to the previous integer `c` has for `d`; the integer over 10^`d` |
| `15 + s` | an object of shape `s`. If `s` is the number of shapes so far, the shape is new: its key count and keys follow (*names*, below). Then the values, each in the context named by its key, or in the empty context if the key is 16 hex digits (asset entries) |

*Names* (keys, tags, attribute names) are strings in the context `"` (one quote, which no key can be), and counts of names are varints from its `len` column.

**Node** `[id, tag, ...]`: varint `h` from the `head` column of the context `"`, then a signed step from its `id` column: the id is the previous node's id + 1 + step.

- `h = 0`: the node with that id, exactly as it was last written, with everything in it. (The previous id is then the last id read when it was written.) A keyframe is mostly these.
- Otherwise the element head number `h - 1`. If that is the number of heads so far, it is new and follows: the tag (a name), the number of parts (from `len`), and for each part a varint from `len`: `0` any value, `1` children, `2` a string, `3 + n` an object of `n` strings and its `n` names.
- Then the parts in order: a value in the context named by the tag; children, a varint count from `len` of the context `#` and that many nodes; a string in the context `#`; or the object's strings, each in the context `@` followed by its name.

The root is a value in the empty context. The JSON is compact (no spaces), and must come out exactly as long as declared, using every column to its end. Anything else is `INVALID_DCAST`. An array of the form `[integer ≥ 0, string, ...]` is written as a node wherever it occurs.

Implementations: `crates/domcast-format/src/timeline.rs` (both ways), `packages/player/src/timeline.ts` (decoder). Test cases with their exact bytes: `crates/domcast-format/tests/fixtures/timeline-cases.json`.

---

## 2. Top-Level JSON Payload (`DcastDocument`)

```ts
export interface DcastDocument {
  v: 1;
  meta: DcastMeta;
  /** Asset table keyed by the lowercase hex SHA-256 of the raw bytes: its 16-hex (64-bit) prefix, or the full 64 hex when
   *  the prefix already names different bytes in the file (writers compare bytes; an asset never stands in for another). */
  assets: Record<string, AssetEntry>;
  /** Optional audio tracks referencing keys in `assets`. Empty/omitted when silent. */
  audio?: AudioTrack[];
  /** Monotonically non-decreasing events sorted by timestamp `t` (ms from 0). Media events
   *  (`tile`, `aud`) carry their capture time; at equal `t` they follow state events. A live
   *  stream sends media as its own track, in capture order, interleaved with state frames as
   *  each is ready (its `t` may be below a state event sent before it). */
  events: DcastEvent[];
  /** Optional data-only annotations sorted by `t`. Omitted when empty (older files have none). */
  annotations?: Annotation[];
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
  durMs?: number;              // how long it plays on the timeline; absent = to the end of its sound
  rate?: number;               // playback rate; default 1.0
  gain?: number;               // default 1.0
  kind: "mic" | "tab" | "narration";
}
```

### `Annotation` (optional track, data only)

```ts
export interface Annotation {
  id: string;                          // unique within the file (`domcast annotate` assigns a1, a2, …)
  t: number;                           // ms from 0
  dur?: number;                        // ms; omitted = a point in time
  kind: "note" | "chapter" | "callout"; // writers use these; readers keep unknown kinds
  text: string;
  target?: { id?: number; sel?: string }; // node id in the epoch active at `t`, and/or a CSS selector
  meta?: unknown;                      // free-form JSON for the consumer
}
```

Annotations never carry pixels or styling and players never paint them: a player exposes them
(`annotations(player)` from `@domcast/player/extras`) and the consumer decides what, if anything, to show.
Backward compatible: v1 readers that predate the field ignore it, and files without annotations
encode exactly as before. Timeline edits move annotations with the timeline (§2.1).

### 2.1 Time

Every time in a document is on one timeline (ms from 0 to `durationMs`), and an operation that changes
time (`edit --trim/--cut/--speed/--compress-idle`, `concat`) changes all of them together, through one
monotonic map (`domcast-format::retime`):

| Value | Under an edit |
|---|---|
| **Positions:** event `t`, `meta.pages[].t`, `meta.markers[].t`, annotation `t` and `t + dur`, `durationMs` | go where their instant goes. One that is cut away is dropped (the page a cut ends on moves to the join); an idle pause that is compressed keeps what stands in it |
| **Clocks:** `anims`/`anim` (start, rate), `trans`/`tr` (`t`, `d`, `delay`, `span`), `media` (`ct` at `t`, `r`), audio tracks (`startMs`, `offsetMs`, `durMs`, `rate`) | show at every kept instant what they showed there: at 2x a 300 ms fade is recorded as 150 ms, an animation's rate and a video's `r` as 2 |
| **Not on the timeline:** a paused animation's own time (rate 0), `aud.d`/`aud.f` (length of the coded sound; live streams only), `net.durMs` (what the request took), `createdAt` | unchanged |

At a join (a cut, a change of speed) the clocks that run on are stated again for what follows: a
keyframe and the state after it (§4) when events were removed, else a `mut` and `media` events. A
transition or an audio track that crosses a join becomes one record per stretch.

`verify` checks that times agree, and `inspect` lists what does not (`time_errors`):

- `CLOCK_OUT_OF_TIMELINE`: an animation or transition starts after the timeline ends.
- `CLOCK_AHEAD_OF_EVENT`: one starts after the second state read (`kf`/`mut` time) following the event
  that reports it. A read is stamped when it begins, and its reports may race the next one, so a
  clock can start a little after its event, but never later than that.
- `INVALID_CLOCK`: a negative length.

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
- An asset's key is the hash of its **raw** bytes; dedup, `HAVE` and redaction work on raw bytes. The key is the 16-hex prefix unless that prefix already names other bytes in the file, then the full 64-hex hash.
- Writers store text-like assets gzip-encoded (`enc: "gzip"`): every mime `text/*`, `*+xml` (e.g. `image/svg+xml`), `*+json`, `application/json`, `application/javascript`, `application/xml`, `application/wasm`, and uncompressed font files `font/ttf`, `font/otf`. The mime decides, with no size threshold. Already-compressed formats (WebP, PNG, JPEG, WOFF/WOFF2, video, audio) stay identity.
- Readers decode by `enc` (unknown encoding = error). Files without `enc` are identity, so older files stay valid.
- Streams send the same encoded bytes in `ASSET` frames with `enc` in the chunk header.
- `verify` checks that each asset's decoded bytes hash to its key (`ASSET_HASH_MISMATCH`).

### Asset closure
- A file holds exactly the closure of what its timeline references: the asset keys named anywhere in the document (events, audio, annotations, metadata) plus, transitively, the keys named inside referenced text assets (a stylesheet's `url()`s). Writers drop any other asset (`DcastArchive::encode` does; the mirror of `verify`'s dangling-reference checks). Readers need nothing new: older files with extra assets stay valid, and any decode/encode drops the extras.
- `data:` URLs are self-contained and writers keep them inline: packed one by one, many small images (e.g. a stylesheet's SVG icons) lose the context they share under one gzip stream. `domcast opt` packs them as assets only when that makes the file smaller (e.g. one image used in several attributes).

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
  css: string;                 // the page's CSS text, with dcast://a/<hash> URLs (interaction pseudo-classes stay as written; the player maps them, see §5); stored as a text/css asset reference, §3.1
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
  colorScheme?: "light" | "dark";  // the page's preference (prefers-color-scheme), not a used scheme: players apply it once to the replay frame's
                               // owner (every document and nested frame inherits it, as live) and never force it into a document
  scroll: [number, number];    // [scrollX, scrollY]
  sheets: StyleSheetRecord[];
  adoptedSheets?: number[];    // ordered sheet IDs for document.adoptedStyleSheets
  tree: DomNode;               // root document container: [0, "#doc", {}, [doctype, html]]
  inputs?: InputState[];
  topLayer?: TopLayerState[];
  scrollbar?: number;          // vertical scrollbar gutter (CSS px) this document's recorded layout reserved; 0 = none (overlay/hidden); absent in a nested #f = browser default
  scrollbars?: "hidden" | "overlay" | { gutter: number }; // the recorded browser's scrollbars, for EVERY scroller (§3.2)
  fonts?: string;              // the recorded browser's platform fonts: @font-face rules over packed font files (§3.3)
  webfonts?: string[];         // web font families (sorted) loaded in the recorded page, frames of its origin included (§3.3)
  opaque?: number[];           // node ids whose content is pixels, not DOM (canvas, video without a fetchable src)
  // Layout and timing state the DOM doesn't carry, read from the engine. A replay applies it as state at t, so
  // playback and seek agree and neither depends on what the replay itself rendered or animated before:
  sizes?: [number, number, number][];          // [id, w, h]: border box of each content-visibility:auto element (its size
                                               // depends on what it last rendered); players set it as the element's box
  anims?: [number, string, number, number][];  // [id, animationName, start (timeline ms), playbackRate]: running CSS animations;
                                               // rate 0 = paused, start = its currentTime. Players set currentTime = (t - start) * rate
                                               // Only document-timeline (time-based) ones: a scroll-/view-driven one follows the recorded
                                               // scroll offset; players never time it (setting a time on it throws)
  trans?: Transition[];        // running CSS transitions; players run each as a Web Animation at t - t0 (the replay starts none itself)
  vstyle?: [number, string][]; // [id, "prop:value;..."]: computed box styles of each <video> (see 4.2)
}

export interface Transition {  // a CSS transition as the engine ran it
  id: number; p: string;       // element; property as Web Animations names it (e.g. "backgroundColor")
  t: number; d: number; delay?: number; e?: string;  // start (timeline ms), duration, delay (ms), timing function (default linear)
  from: string; to: string;    // computed values
  span?: [number, number];     // the stretch of the timeline [from, to) this record is for; absent = the whole transition.
                               // An edit that changes time in the middle of one leaves a record per stretch (§2.1)
}
```

### 3.0 Node ids

Node ids are the writer's own: positive integers, unique and stable for a node's life in the
recording, and unrelated to any browser's internal ids. The recorder hands them out 1, 2, 3, … in
the order its structure reads first see each node (document order for a document read whole; a
report about a node no read has seen yet waits for the read), so the same page recorded by any
host gives the same ids. `0` is never a node (`scr` uses it for the window, `ptr.focus` for
"nothing focused").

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
- `"hidden"`: the browser drew none whatever the page's scrollbar styles (headless Chrome with `--hide-scrollbars`, which the recorder knows when it launched the browser). No scrollbar takes room, overriding the page's scrollbar styles, in shadow trees too; but a gutter the page asks for (`scrollbar-gutter: stable`, on any element) keeps the classic width, as it does in such a browser. Players hide only overflow-driven scrollbars.
- `"overlay"`: scrollers take no room unless the page styles their scrollbars. Replays use zero-width scrollbars at the lowest priority (`:where(*)`), so the page's own scrollbar styles still apply.
- `{gutter: N}`: classic scrollbars of N px, again at the lowest priority. Chromium and WebKit only; Firefox cannot set a pixel width.

`scrollbar` is the root's measured gutter width; it applies to the root whatever `scrollbars` says.

### 3.3 Fonts

**Web fonts** travel as the page's `@font-face` rules and the files the browser loaded. It loads a face when text needs it (or the page asks for it, e.g. a preload), so which fonts are used is recorded: a writer never drops one because no `font-family` seems to name it (the `font` shorthand, custom properties, escapes and SVG attributes name fonts too). `FrameSnapshot.webfonts` lists the families loaded at that moment (the page's `document.fonts`, read with every state read); `mut.webfonts` restates the list whole when it changes. Players ignore it; `domcast verify --browser` fails a replay that lacks one of them. Faces a script adds (`document.fonts.add`) are listed but not packed, so such a recording fails that check (**known limit**).

**Platform fonts:**


A page names font families (`Verdana`, `-apple-system`, `sans-serif`, `system-ui`); the recorded browser resolved them against **its** machine's fonts, a replay against the viewer's. Web fonts travel as the page's `@font-face` rules and their bytes. Platform fonts travel in `FrameSnapshot.fonts`, a CSS text of `@font-face` rules for that document. The page and each nested frame have their own, whose web fonts and default font are their own too. When a document's text uses a platform face not mapped yet, the rules are restated whole: the page's by `mut.fonts`, a nested frame's by `mut.frameFonts` (`[id, fonts]`, `id` the frame's `#f` node, at any depth):

- **What is recorded (engine truth).** Each state read's `DOMSnapshot` gives every text run's computed `font-family` list, weight, style and stretch (a *request*); after a read that added elements, a `DOMSnapshot` of those properties alone does the same (at most a tenth of the recording time), so added text gets its faces with the next reads, not at the next full read. For each new request, `CSS.getPlatformFontsForNode` on an element with such a run says which platform faces rendered it. The face that resolved the request is packed (the face named by the earliest family of the list, else, for a generic, the one that rendered the most glyphs); faces that only filled in characters it lacks (system fallback, e.g. emoji or CJK) are not. A request a web font rendered maps nothing.
- **Names.** The request's first family that is not one of the page's `@font-face` families maps to the face: `@font-face{font-family:<name>;src:local("<PostScript name>"),url("dcast://a/<hash>");font-weight:…;font-style:…;font-stretch:…}`. The descriptors are the face's own (a variable font's are its axis ranges, and it has no `local()`), so CSS font matching picks it, or synthesizes bold/italic, as the platform did. `local()` first: a viewer that has the face renders it with its own platform, as recorded. Two requests that map one name to different faces under the same descriptors prove the name unavailable on the recorded platform: it gets `src:local("dc-none")` (never loads, so the list moves on) and those requests map their next family.
- **Generic families.** No `@font-face` can name a generic keyword, so a generic maps to `"dc-<generic>"` (`dc-sans-serif`, `dc-serif`, `dc-monospace`, `dc-system-ui`, `dc-cursive`, `dc-fantasy`), and players rewrite each generic keyword in a declaration value (sheets and `style` attributes, outside strings and `url()`) to `"dc-<generic>",<generic>`: the recorded face first, the viewer's generic if the recording has none. Exception: a `monospace` that is its list's only family stays as written, because CSS sizes text in exactly `font-family: monospace` from the browser's fixed-font size (13px), which any other family list loses (**known limit**: such text uses the viewer's monospace face). Chrome on macOS reads the name `BlinkMacSystemFont` as a family named `"system-ui"` (a name, not the generic) and computes it so. Its faces are therefore mapped under both names: those of a text run that asked for `BlinkMacSystemFont`, else (recorded on macOS) those of `system-ui`.
- **Default font.** `:where(:root){font-family:<the root element's computed font-family>}` comes first: the page's, or the recorded browser's default font when the page sets none (e.g. `Times`), at zero specificity.
- **Priority.** Players apply `fonts` before every page sheet, so the page's own `@font-face` rules for a family win.
- **Not packed:** macOS's system UI faces (PostScript names starting with `.`, e.g. `.SFNS-Regular` behind `system-ui`/`-apple-system`/`BlinkMacSystemFont`): pages cannot name them (no `local()` reaches them), and CoreText renders them with size-specific tracking (`trak`) no web font gets, so a packed copy replayed on a Mac renders wider or narrower than recorded (where the viewer's own `system-ui` is exact). Those requests stay the viewer's: on other platforms such text uses the viewer's system font.
- **Known limits.** Platform rendering differences the bytes do not carry: Chrome on macOS adds 15% to the ascent of Times, Helvetica and Courier, so their lines are taller there than the same file's elsewhere; rasterization (hinting, subpixel positioning) differs between platforms. Browsers drop Apple's layout tables (`morx`, `kerx`) from web fonts, so a macOS face whose ligatures or kerning are only there (Baskerville's `fi`, Bangla MN) is drawn without them where `local()` does not find it. Skia, whose axes are not in CSS's units, and PingFang, whose file macOS keeps under other names, are not packed.
- **Source of the bytes.** CDP names faces but never hands out font files. The native recorder reads them from the font directories of its own machine (macOS: `/System/Library/Fonts`, `/Library/Fonts`, `~/Library/Fonts`, `/System/Library/AssetsV2`; Linux: `$XDG_DATA_HOME/fonts`, `~/.local/share/fonts`, `~/.fonts`, `/usr/local/share/fonts`, `/usr/share/fonts`), finding a face by PostScript name (its `name` table or a variable font's named instance), and writes one face of a collection (`.ttc`) as a standalone font. It does so only when it launched the browser (an attached browser, `--cdp`, may run elsewhere). The WASM engine (Playwright, the extension) has no file access: its recordings carry no platform fonts unless the host injects a `FontFiles` implementation (`RecorderEngine::enable_platform_fonts`).
- **Privacy and licensing.** Only faces the page's text actually resolved to are packed, never the font list of the machine. `domcast rec --no-platform-fonts` / `domcast live --no-platform-fonts` packs none (replays then use the viewer's fonts for those names). Packed TTF/OTF files are gzip-encoded (§2). A recording packs whole faces, and a live stream references them (a viewer gets subsets first, STREAM.md); `domcast opt` subsets every font to the characters the recording can draw (its text, and what CSS and the browser add: generated content, list markers, letter case, composed marks), keeping its rendering: fonts with layout, variation or other tables through HarfBuzz's subsetter (every layout feature, name and table kept, glyph ids unchanged; only glyphs no kept character reaches lose their outlines; TrueType fonts also keep the letters FreeType's auto-hinter measures a script by, so text is hinted the same on Linux). Font licences differ: a recording that packs platform fonts redistributes (subsets of) the recording machine's fonts; use `--no-platform-fonts` where that is not acceptable.

---

## 4. Event Tuples (`DcastEvent`)

Every event is `[t_ms: number, code: string, payload: object]`:

| Code | Payload | Description |
|---|---|---|
| `"kf"` | `{ epoch: number, frame: FrameSnapshot }` | Full keyframe (`t=0`, every full-page `nav`, and periodic ~5s / ~500 mutations for `<30ms` backward seek). State outside the tree is re-stated at the same `t` right after it: element scroll offsets (`scr`), the latest frame of every canvas (`can`) and the interaction state (one `ptr` with the `hover` chain, `focus`/`fv`, and `k: "d"` on the pressed element if any), so a seek never depends on events before the keyframe |
| `"mut"` | `{ epoch: number, add?: Array<{ p: number, prev?: number | null, n: DomNode }>, rem?: number[], txt?: Array<[number, string]>, attr?: Array<[number, string, string | null]>, top?: TopLayerState[], size?: Array<[number, [number, number] \| null]>, anim?: Array<[number, string, [number, number] \| null]>, tr?: Transition[], vstyle?: Array<[number, string]>, fonts?: string, webfonts?: string[], frameFonts?: Array<[number, string]> }` | rAF-coalesced DOM mutation batch (`p` = parent nodeId, `prev` = previousSibling nodeId, `null` or absent for first child), plus changes of the frame's `sizes`, `anims` (`null` = stopped), `trans` (started), `vstyle`, `fonts` and the nested frames' `fonts` (`frameFonts`), both restated whole |
| `"css"` | `{ epoch: number, op: "add" \| "replace" \| "insert" \| "delete" \| "adopted", sheetId?: number, css?: string, idx?: number, rule?: string, ownerId?: number, sheetIds?: number[] }` | Live CSSOM / `adoptedStyleSheets` update |
| `"inp"` | `{ epoch: number, id: number, val?: string, chk?: boolean, sel?: number }` | Form element value/checked/selectedIndex update |
| `"scr"` | `{ epoch: number, id: number, x: number, y: number }` | Scroll (`id = 0` for window) |
| `"ptr"` | `{ epoch: number, k: "m" \| "d" \| "u" \| "c", x: number, y: number, id?: number, tx?: number, ty?: number, sel?: string, label?: string, hover?: number[], focus?: number, fv?: boolean, loc?: Locator }` | Pointer move/down/up/click + hover/focus node IDs. `x`/`y` are raw viewport CSS px; `id` is the target node and `tx`/`ty` (0..1) the pointer offset within that node's border box, so a player can re-derive the cursor after edits reflow the layout (optional; older files omit them). `id` is the event's own target (keyboard-activated clicks carry the target's centre as `x`/`y`). `fv` = the focused element matches `:focus-visible` (absent = not visible). Focus is state: `focus: 0` (the document) = nothing focused (a blur); a `ptr` without `focus` leaves it unchanged, and a player at `t` shows the last `focus` at or before `t` in that document (older files state no blur) |
| `"sel"` | `{ epoch: number, aId: number, aOff: number, fId: number, fOff: number }` | Text selection range |
| `"vp"` | `{ w: number, h: number, dpr: number }` | Viewport resize |
| `"can"` | `{ epoch: number, id: number, asset: string, w: number, h: number }` | Canvas bitmap snapshot (WebP). The recorder emits it only when tile capture is off (a build without the `tiles` feature, or the WASM engine without an injected encoder); with tiles, a canvas is a `tile` track (§4.1). Keyframes re-state whichever is in use |
| `"tile"` | `{ epoch: number, id: number, w: number, h: number, box?: [number, number], a?: string, key?: true, codec?: string, drm?: true, snd?: true }` | One frame of an element's pixel tile (see §4.1) |
| `"media"` | `{ epoch: number, id: number, k: "play" \| "pause" \| "seeked" \| "rate" \| "vol" \| "ended" \| "time", ct: number, p: boolean, r?: number, vol?: number, muted?: boolean }` | Playback state of a `<video>`/`<audio>` whose bytes are packed (see §4.2) |
| `"aud"` | `{ a: string, codec: string, sr: number, ch: number, d: number, f: number }` | A run of the page's sound as the browser played it (see §4.2.1) |
| `"nav"` | `{ epoch: number, url: string, title: string, kind: "load" \| "spa" }` | Navigation event (`load` is followed immediately by a `"kf"` in the new `epoch`) |
| `"log"` | `{ lvl: "log" \| "info" \| "warn" \| "error", text: string }` | Optional console message (`--trace`) |
| `"net"` | `{ method: string, url: string, status: number, durMs: number, reqBytes?: number, resBytes?: number, reqBody?: string, resBody?: string }` | Optional redacted network entry (`--trace`) |
| `"mark"` | `{ name: string, label?: string, id?: number, sel?: string, data?: unknown }` | Named chapter/step marker (zero visual opinion) |

### 4.1 Pixel tiles (`tile`)

Pixels are used only where pixels are the only truth: the elements in `FrameSnapshot.opaque` (canvas 2D/WebGL, `<video>` whose source is `blob:`/MediaSource or absent). A video's source is its `currentSrc`; until the browser has selected one (`currentSrc` is empty for a moment after the element is inserted), it is the source the markup declares (`src`, else the first `<source src>`), so a `<video src>` with a fetchable file is never taken for pixels. Each such element `(epoch, id)` has one video track:

- Every `tile` event is one coded frame, stored as asset `a` (mime `video/x-dcast-tile`). `w`/`h` are the coded size in **device pixels** of the element's **content box**. Frames at the same size form one decodable run that starts with a `key: true` frame carrying the WebCodecs `codec` string and `box`, the content box in CSS px. A size change starts a new key frame.
- The codec is whatever the `codec` string names; players configure WebCodecs `VideoDecoder` with it. The recorder writes **VP9** (royalty-free): profile 0, 8-bit 4:2:0, BT.601 limited range, signalled in the full string `vp09.00.<level>.08.01.06.06.06.00` (Chrome takes the colour space from the string, not the bitstream). The `<level>` is the smallest VP9 level that fits the tile.
- A frame is emitted only when the element's pixels changed. There is a key frame at least every 2 s and at every engine `kf` (same `t`) at which the element is painted. So decoding at time `t` needs only the frames from the last key frame `<= t`, and a stream joiner never needs data from before the `kf` it starts at.
- Only what the engine paints has pixels: an element that is not rendered, hidden (`visibility`, `opacity: 0`, its own or an ancestor's) or skipped (`content-visibility`) gives no frames until it paints, then a key frame if a `kf` passed meanwhile.
- Parts of the box outside the viewport keep their last captured pixels.
- `t` is when the pixels were captured. `snd: true`: the element is a video playing its own sound (playing, not muted, volume above 0); players show its frames on the sound's clock (§4.2.1). Other tiles (canvas, WebGL, silent video) show as soon as decoded.
- Live (`domcast live`, experimental and not part of v1), tiles are real-time tracks: every frame the compositor makes (a playing video's own rate, up to 60/s), at a constant bit rate the stream sets from its viewers' links. When that rate is too low for the box at device pixels (under ~0.1 bit per pixel per frame), the coded size `w`/`h` is a fraction of it (3/4, 1/2, 3/8 or 1/4) and players stretch it over `box`. Live, every `<video>` is a tile track (none is packed: the viewer sees the picture now, not after its file has crossed the link) and its sound is the page's (`aud`).
- `drm: true` (no `a`): the element plays protected (EME) media, whose pixels the compositor cannot expose. Players show a labelled placeholder in its box.
- Files and live streams carry the same events. In a stream each access unit is an `ASSET` frame sent before its `tile` event.
- Player: decode with WebCodecs `VideoDecoder` (software decoding preferred, for identical pixels everywhere) from the last key frame. A player that can't show a tile must say so (console error and a placeholder), never leave the element silently empty. Show the frame in the element's own box: a replayed `<video>` plays it directly; a `<canvas>` gets a child `<video data-dc-tile>` of size `box` (the replay document runs no script, so a canvas there renders its children, not a bitmap).

### 4.2 Synced media (`media`)

A `<video>`/`<audio>` with a fetchable source keeps its `src` (packed as `dcast://a/<hash>`). Its playback is described by `media` events:

- Every event carries the **full state**: `ct` = `currentTime` (s), `p` = `paused`, `r` = `playbackRate` (default 1), `vol`, `muted`. `k` is only the reason it was sampled (`time` = periodic/keyframe sample).
- The state at timeline time `t'` is the latest event `(t, state)` with `t <= t'`. Position = `ct` when `p`, else `ct + (t' - t) / 1000 * r`.
- Recorders emit a `k: "time"` sample per media element right after every `kf` (so seeks and stream joins need no earlier events) and on every play/pause/seeked/ratechange/volumechange/ended. While paused, `ct` should be the media time of the **presented** frame (`requestVideoFrameCallback` `mediaTime`): just after `pause()` the shown frame can be one frame ahead of `currentTime`.
- Players set the element's position exactly when paused. While playing they let it run and correct only drift above ~0.3 s.
- A replay presents a `<video>` as an `<img>` with the video's id (pixels in a replay are images; and a `<video>` in a document that runs no script shows the engine's native media controls in some engines, which are browser chrome, not page content, so a replay never shows them). The player plays the file host-side, sets the image to the frame it shows (so `object-fit`/`object-position` apply) and plays the sound from there. Page rules written for `video` don't match the image, so it carries the video's computed box styles: `FrameSnapshot.vstyle` `[[id, "prop:value;..."], ...]`, read from the engine at every state read, and their changes in `mut.vstyle`. Its media attributes (`src`, `controls`, `autoplay`, ...) don't apply; `poster` is its image until the first frame. An element with packed media shows them, not any pixel tiles of it.

### 4.2.1 Sound (`aud`)

The page's sound as the browser played it (every element and Web Audio, mixed), captured by the host (headless Chrome has no speakers: `domcast live` gives it a PulseAudio sink of its own). Each `aud` event is `d` ms of sound starting at its `t`, coded as `codec` (`"opus"`) packets of `f` ms at `sr` Hz with `ch` channels. Asset `a` (mime `audio/x-dcast-opus`) holds the packets back to back, each prefixed with its length (u16 little-endian). Runs follow each other without gaps or overlap while the capture runs.

Players decode with WebCodecs `AudioDecoder` and play the runs back to back; a `snd` tile frame of time `t` shows when the sound of time `t` is heard (only an element's own sound gates its frames). A live player buffers by the largest lateness it sees (and gives the delay back when runs arrive with room to spare); a late run of silence is skipped, not waited for.

### 4.3 Forward compatibility

v1 is frozen; later writers add to it only in ways a v1 reader survives, and v1 readers keep what
they don't understand, so an older tool never erases a newer writer's data.

- **Unknown event codes.** Readers MUST accept an event `[t, code, payload]` whose `code` they
  don't know (`payload` any JSON value), skip it when playing or building state, and write it back
  unchanged (code, payload and its place in the timeline) on every rewrite: `opt`, `patch`,
  `annotate`, `edit`, `concat`. Timeline edits move its `t` like any event's and drop it when its
  time is cut away. A text rule (`patch --redact-regex`, `--replace`) reaches its strings too.
- **Unknown object fields.** Every object of the format (the document, `meta`, asset entries,
  audio tracks, annotations, frames and their records, every event payload) may carry fields a
  reader doesn't know. Readers MUST keep them and write them back unchanged with the object they
  belong to. A rewrite that drops an object drops its unknown fields with it. (A stylesheet text
  asset's entry keeps them while its text is unchanged.) DOM node tuples (§3) are positional
  and closed: new node data goes in a new event or object field, never a new tuple position.
- **Enumerations** (`k`, `op`, `lvl`, ...) are closed: a new value is a new event code or field,
  so a v1 reader never mis-reads an event it thinks it knows.
- **Time.** `t` never decreases along `events`; `verify` reports a regression
  (`NON_MONOTONIC_TIMESTAMP`) and fails.
- **Must-understand features.** A feature an older reader would silently misplay (rather than
  skip) sets one of header bits `16..31` (§1) and is defined with its bit. A reader that sees a
  must-understand bit it does not implement refuses the file with `UNSUPPORTED_FEATURE` and
  writes nothing. Bit `16` is the structured encoding (§1.1). Bits `3..15` are for features an older reader can safely ignore.

---

## 5. Sanitizer Allowlist / Denylist Contract (Enforced in Rust AND JS Player)

Both `domcast-format::sanitize` (Rust) and `@domcast/player` (JS) MUST enforce identically:
- **Forbidden element tags (dropped with subtree):** `script`, `noscript`, `object`, `embed`, `applet`, `base`, `frame`, `frameset`
- **Forbidden `<meta>`:** any `<meta>` with `http-equiv` matching `refresh` or `content-security-policy` (case-insensitive)
- **Forbidden attributes:** any attribute starting with `on` (e.g., `onclick`, `onerror`, `onload`), `autofocus` (page behaviour; focus is recorded state), `srcdoc` on `<iframe>`, `data-dc-s` (the replay's interaction state, below)
- **Forbidden URI schemes** in `href`, `src`, `xlink:href`, `action`, `formaction`, `poster`, `data`, CSS `url(...)`: `javascript:`, `vbscript:`, `data:text/html`
- **Replay is a closed document:** clicks never navigate the replay or change its recorded state (capture-phase `preventDefault`); a clicked link is reported to the embedder (`player.on("link", {ms, href, nodeId})`), which decides what to do.
- **Interaction state is recorded state:** in style-rule selectors only (not at-rule preludes, declarations, strings, comments, escapes, or after a pseudo-element) the player rewrites `:hover`, `:active`, `:focus`, `:focus-visible`, `:focus-within` to `[data-dc-s~=hover]`, `[data-dc-s~=active]`, `[data-dc-s~=focus]`, `[data-dc-s~=focus-visible]`, `[data-dc-s~=focus-within]` and `:defined` to `:not([data-dc-undefined])`, and sets those tokens of `data-dc-s` from `ptr` (`hover` chain; `:active` and `:focus-within` on the element and its flat-tree ancestors). Same specificity as the pseudo-class. The state lives in an attribute no recording writes, so a recorded `class` write never clears it; after a keyframe rebuild the player restores the focus, hover chain and pressed element as of that time (the recorder also re-states them after every `kf`).
- **Iframe replay sandbox:** `<iframe sandbox="allow-same-origin">` (NEVER `allow-scripts`), with injected `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline' blob: data:; img-src blob: data:; font-src blob: data:; media-src blob: data:;">`.

---

## 6. Exit Codes & JSON Error Contract (CLI)

- `0`: Success
- `2`: Invalid CLI arguments, selector syntax, or timestamp range
- `3`: File, node ID, or selector not found
- `4`: Output already exists (pass `--force` or `--in-place`)
- `5`: Browser / CDP connection failure or timeout (retryable)
- `6`: Policy gate failed (e.g. `--verify-no-pii` or `domcast verify` invariant failed)
