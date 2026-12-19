# `domcast` — CLI & SDK/API Design Spec (Agent-Native + Dev-First)

> Designed jointly from `clig.dev`, `asciinema` 3.0, `playwright-cli` (token-efficient snapshot/ref ergonomics), and 2026 agent-friendly CLI standards (pristine `stdout`, semantic exit codes, self-correcting errors, non-blocking sessions).

---

## 1. Universal CLI Contract (Why Both Humans & Agents Love It)

1. **Pristine `stdout` / `stderr` separation:**
   - `stdout`: **data only** (clean summary in TTY; strict valid JSON with `--json` or `DOMCAST_FORMAT=json`). Never print spinners, banners, or ANSI color codes when non-TTY or `--json`.
   - `stderr`: progress bars, warnings, truncation notices, live session logs.
2. **Semantic exit codes (deterministic agent control flow):**
   - `0` — Success
   - `2` — Invalid arguments / bad CSS selector / bad timestamp range (agent fixes flags)
   - `3` — Input file, node ID, or selector match not found (agent queries `inspect`)
   - `4` — Output file exists without `--force` (prevents silent overwrite)
   - `5` — Browser / CDP connection failed or timed out (retryable)
   - `6` — Policy gate failed (e.g., `--verify-no-pii` detected residual secret in output)
3. **Self-correcting JSON errors:**
   ```json
   {
     "error": {
       "code": "SELECTOR_NOT_FOUND",
       "message": "Selector '#submit' matched 0 nodes across demo.dcast",
       "hint": "Inspect interactive elements at a timestamp to find valid selectors or node IDs.",
       "next_commands": [
         "domcast inspect demo.dcast --json",
         "domcast inspect demo.dcast --at 2.0s --boxes"
       ]
     }
   }
   ```
4. **Zero blocking prompts & token-budget safety:**
   - Never block on `[y/N]` when stdin is non-TTY; require `--force` / `--in-place` explicitly and support `--dry-run` on every mutating command.
   - Never dump 50k-token raw HTML by default: `inspect` defaults to ~400 tokens; `--at` defaults to a compact Playwright-style semantic tree (`--depth 6`, `--max-chars 8000`) with an explicit `stderr` truncation notice and drill-down flags (`--selector`, `--around n42`, `--raw-html`).
5. **Deterministic config precedence:** CLI flags > `DOMCAST_*` env vars > `~/.config/domcast/config.toml` > defaults.

---

## 2. Complete Command Tree (10 Orthogonal Commands)

### 2.1 Capture
```bash
# 1) Interactive human recording (opens Chrome, multi-page, Ctrl+C stops & optimizes)
domcast rec demo.dcast https://myapp.com --size 1280x800 [--audio mic|tab] [--trace] [--redact-preset pii]

# 2) Attach to an existing Chrome / BrowserOS / Playwright CDP endpoint
domcast rec demo.dcast --cdp 9222          # auto-resolves http://127.0.0.1:9222/json/version
domcast rec demo.dcast --cdp ws://...

# 3) Wrap any script/test command (like `asciinema rec -c` — sets DOMCAST_CDP_URL, auto-stops on exit)
domcast rec demo.dcast -- node scripts/demo-flow.mjs
```

**Non-blocking session commands (built specifically for AI coding agents driving BrowserOS/Playwright):**
```bash
# Start recording in background & return immediately with JSON session handle
domcast start demo.dcast --cdp 9222 [--trace] [--json]
# -> { "session": "s1", "pid": 48210, "out": "demo.dcast" }

# Drop named chapter / step markers while the agent drives the browser
domcast mark "create-project" --label "Create a new workspace" [--selector "#new-btn"]

# Stop cleanly, flush final keyframe, optimize, and return compact stats
domcast stop [--session s1] [--json]
# -> { "file": "demo.dcast", "bytes": 148220, "duration_ms": 14200, "pages": 3, "clicks": 6 }
```
*Why this matters for agents:* Agents don't have to juggle background subshells, `SIGINT`, or timing races — just `start` → drive browser → `mark` → `stop`.

**A killed recorder loses at most its last moments.** While it records, `rec -o demo.dcast` journals
the recording to `demo.dcast.journal` (a background session: `<sessions dir>/<id>.dcast.journal`):
the events and assets as a live stream would send them, already redacted with the `--redact` rules.
A normal stop writes `demo.dcast` and removes the journal. After a kill (`SIGKILL`, an agent's
timeout, a crash), recover it:
```bash
domcast repair demo.dcast.journal [-o demo.dcast] [--json]
# -> { "ok": true, "file": "demo.dcast", "recovered": { "complete": false, "events": 412, "end_ms": 9870, ... } }
```
The recovered file passes `domcast verify` (or nothing is written); its redaction is the stream's
(each event as it was made), not the whole-recording pass a normal stop runs. `rec` refuses to start
over a journal left at its output (`OUTPUT_EXISTS`, exit 4) unless `--force`.

---

### 2.2 Transform (Pure File-Level `.dcast` → `.dcast`)
Immutable by default (`-o out.dcast`, or `--in-place`; all support `--dry-run --json`).

```bash
# Optimize: SHA-256 asset dedup, WebP transcode, unused CSS/font pruning, native Rust font subsetting
domcast opt raw.dcast -o demo.dcast [--webp-quality 82] [--keyframe-every 5s] [--no-subset-fonts]
# opt never makes a file bigger: a size-only transform (keyframes, packing data: URLs) is kept only
# when the file is smaller with it; if nothing helps, the input is written byte for byte ("kept_input").
# Fonts are subset only when no table that affects rendering (GSUB/GPOS/kern, variations) would be lost.
# PNGs become lossless WebP only when opaque and plain sRGB (identical pixels in Chrome); JPEGs stay.

# One general, non-opinionated DOM rewrite primitive (permanently modifies every keyframe, mutation, input, & trace)
domcast patch raw.dcast -o clean.dcast \
  --replace "real@corp.com=alex@acme.dev" \
  --replace "re:/sk-[A-Za-z0-9]{20,}/=sk-demo-redacted" \
  --redact ".api-key,[data-pii]" \
  --remove ".intercom-launcher,.cookie-banner" \
  --set ".pricing-card@data-featured=true" \
  [--from 2.0s --to 6.5s] \
  [--spec patches.json] \
  [--verify-no-pii]          # exits 6 if residual email/JWT/API key/card pattern remains!

# Timeline surgery (non-destructive, zero pixel re-encode)
domcast edit demo.dcast -o tight.dcast \
  --trim 0.8s..16.0s \
  --cut 4.0s..6.2s \
  --compress-idle 1.5s       # auto-squashes dead pauses >1.5s down to 0.5s
  --speed 1.25x \
  --speed 8.0s..11.0s=2.5x

# Stitch multiple recordings (e.g. multi-tab or multi-take flows)
domcast concat part1.dcast part2.dcast -o full.dcast
```

Selectors support tag, `#id`, `.class` (escape a literal colon as `\:`), `[attr]`,
`[attr=v]`, `^=`, `$=`, `*=`, `~=`, descendant and `>` combinators, and lists. Anything else
(sibling combinators, pseudo-classes) is an error (exit 2), never a silent zero-match.

**Selector rules apply to the page's state at every moment.** `patch` replays the timeline with
the reconstructor and evaluates each selector after every keyframe and every mutation batch. An
element that matches at any moment (inside `--range`/`--from`/`--to`, if given) is in scope, and so is
every node that is ever inside it. Every place such a node's content is carried is rewritten:
keyframe trees, nodes added later by mutations, later text and attribute changes, form values,
and click labels/locators. That covers nodes that appear after the first keyframe, text that
changes inside them, and elements that only start matching after an attribute change.
A redacted element keeps its box and loses its content: inside it (`--redact`/`--blur`/
`--set-text`), text becomes the placeholder and every attribute is dropped except a layout-only
allowlist (`class`, `style`, `id`, `width`, `height`, `role`, `type`, `hidden`, `dir`, `lang`,
`colspan`, `rowspan`, and domcast's `data-dc-*`), so links, `data-*`, `srcset`, `title`, ARIA text
and media sources go. `url(...)` in inline styles becomes `none`, canvas/video bitmaps are dropped,
and iframe documents inside are redacted whole. Asset bytes that nothing references any more are
left out of the output file. Redaction is
permanent: an element that matches during the range is erased everywhere it appears in the file.
`--remove` drops matching elements and everything later added inside them. `--set-attr`
sets the attribute on every representation of a matching element. Text rules (`--replace`, `--redact-regex`, and `preset:pii` as a match value, e.g. `--replace
'preset:pii=[REDACTED]'`) work per *field*: a node's text, each of its attributes, and its form
value (the `value` attribute and the typed value are one field). If a rule matches a field at
any moment, that field is rewritten at every moment: where a value contains the match it is
replaced in place (keeping its context), and every other value of that field is replaced whole,
so keystroke prefixes ("j", "ja", … "jane.doe@exam"), earlier versions and encoded copies go too.
Without a selector, rules also cover console and network traces, markers, page titles and URLs,
navigation, stylesheets and annotation text. Matching sees one normalised view of every string,
shared with `--verify-no-pii`: the raw string, HTML character references decoded,
percent-decoding (repeated, and with `+` as a space), and each path segment, query key/value and
fragment of URL-shaped values. `--verify-no-pii` fails (exit 6) if any normalised view of any
string in the file matches an email, JWT, API key or card number, or one of the run's own text
patterns.

**Declarative `patches.json` (for reproducible CI & agent edits):**
```json
{
  "ops": [
    { "op": "redact",  "selector": ".api-key, [data-pii]", "placeholder": "••••-••••" },
    { "op": "replace", "match": "re:/\\$[0-9,]+\\.\\d{2}/", "with": "$48,920.00" },
    { "op": "remove",  "selector": ".toast-notification" },
    { "op": "set",     "selector": ".plan-pro", "attr": "data-highlight", "value": "true", "range": ["3.0s", "7.5s"] }
  ]
}
```

---

### 2.3 Inspect (Agent-First 3-Level Drill-Down)
```bash
# Level 1 (~400 tokens): Executive timeline (pages, clicks w/ node IDs & selectors, console errors, failed API calls, markers)
domcast inspect bug.dcast [--json] [--fields meta,clicks,errors]

# Level 2 (~600-1500 tokens): Semantic Playwright-style DOM snapshot at exact ms
domcast inspect bug.dcast --at 4.2s [--selector "#modal"] [--around n42] [--depth 6] [--boxes] [--styles] [--raw-html]
# Example output:
#   @4.20s https://app.local/settings (1280x800)
#   - dialog "Create API Key" [node=n184 box=390,210,500,320]
#     - textbox "Key name" value="prod-sync" [node=n190 box=414,290,452,38]
#     - button "Generate" [node=n195 box=740,468,126,38]
#     - alert "500 Internal Server Error" [node=n201 box=414,344,452,32]

# Level 3: Exact semantic DOM + style + network diff between two timestamps
domcast inspect bug.dcast --diff 3.9s..4.3s [--json]

# Timeline Ctrl+F across every recorded DOM state
domcast inspect bug.dcast --search "Internal Server Error" [--json]

# Asset size audit (exact bytes for timeline, fonts, images, canvas, audio)
domcast inspect bug.dcast --assets [--json]

# Generate a runnable Playwright reproduction test directly from the recording
domcast inspect bug.dcast --to-playwright [-o repro.spec.ts]

# Semantic diff between TWO recordings (or two moments of one): final states by default
domcast diff before.dcast after.dcast [--at-a 3s] [--at-b 4.5s] [--max-changes 200] [--json]
# Example output:
#   diff A@12.30s -> B@10.00s: 1 added, 1 removed, 1 changed, 1 text, 1 assets, 0 stylesheets
#   - html > body > ul#list > li:nth-of-type(2) listitem "Walk dog" (2 nodes) [a:n23]
#   ~ html > body > button button "Add todo" [a:n35 b:n35]
#       @disabled: (none) -> ""
#   ~ html > body > p#status > #text text: "Saved 2 minutes ago" -> "Saved just now" [a:n33 b:n33]
#   + html > body > ul#list > li:nth-of-type(3) listitem "Call mom" (2 nodes) [b:n27]
#   ~ asset d3cf…5f28 -> 2d17…2d8c image/png (2982 B -> 40340 B) https://app.test/logo.png
```

**How `diff` matches elements** (node ids are per recording, so it never uses them): the two
trees are aligned top-down. Under every matched parent, content children (elements, non-blank
text, shadow roots, iframe documents) are aligned in order by a longest common subsequence,
first on an *identity key* — `tag + role + identity`, identity being the `id` attribute, the test
id (`data-testid`/`data-test-id`/`data-test`), or else the accessible name (`aria-label`, `alt`,
`placeholder`, `title`, `name`, then the first 80 characters of text) — then, inside each gap that
leaves, on the *kind key* `tag + role` (text: "text"). Pairs from the second pass are the same
element with changed name, text or attributes. Unmatched nodes are reported once, at their subtree
root, as removed (A) or added (B). Paths are CSS-like (`#id` where present, `:nth-of-type(k)`,
` >> ` into a shadow root or iframe document). Assets are compared by content hash among those the
compared states reference; a removed and an added asset with the same original URL are one
changed asset, and attribute/text values compare asset references by original URL so a changed
image is reported once. Stylesheets are compared by content. `--json` returns
`{ a, b, identical, summary, changes[], assets{added,removed,changed}, styles{added,removed}, truncated }`.
Exit `0` whether or not the states differ (read `identical`); `2` for a timestamp outside a
recording; `3` for a missing file or a timestamp before the first keyframe.

```bash
# Data-only annotations track (immutable by default: -o out.dcast or --in-place; --dry-run)
domcast annotate demo.dcast add --at 3.2s [--dur 2s] [--kind note|chapter|callout] --text "Click Save" \
  [--target n42 | --selector "#save"] [--id step-2] [--meta '{"step":2}'] (-o out.dcast | --in-place)
domcast annotate demo.dcast list [--kind chapter] [--range 1s..5s] [--json]   # -> { "annotations": [...] }
domcast annotate demo.dcast rm a1 a3 (-o out.dcast | --in-place)
# `inspect` lists annotations in its summary. Exit 2: bad kind/time/selector/--meta JSON,
# duplicate id, or neither -o nor --in-place; 3: --target node not present at --at, unknown id; 4: -o exists.
```

---

### 2.4 Export, Preview & Agent Skill

`domcast mcp` serves these commands as MCP tools over stdio (`record_start`, `record_mark`,
`record_stop`, `inspect`, `diff`, `annotate`, `search`, `patch`, `export`). Each tool result is
the CLI's `--json` output.

**Frozen pages (`export --at`).** Same guarantees as replay (`SCHEMA.md` §5): sanitized, every
asset inlined as a `data:` URL, remote subresource URLs dropped (hyperlinks kept), iframes
`sandbox="allow-same-origin"` with their documents in `srcdoc`, and a `default-src 'none'` CSP, so
the page runs no script and makes no request. It restores form state, hover/focus/active classes,
canvas bitmaps (as backgrounds), shadow roots (declarative `<template shadowrootmode>`), open
dialogs/popovers, and the document scroll position (CSS `scroll-initial-target`). The recorded
color-scheme preference is resolved in the page's CSS (`prefers-color-scheme` queries and
`color-scheme: light dark`), so it looks the same under any OS setting. Open it at the reported
`viewport` to match the recording; it reflows like any page at other sizes. Not reproducible
without script, and listed in `approximations` when present: scroll positions of inner scrolled
elements, text selection, and page `::backdrop` styles of modal dialogs. The HTML parser may
restructure DOM that no parser produces (e.g. a `<div>` inside a `<p>` built by script).

**Experimental viewport/theme retarget (`--viewport WxH --theme light|dark`; in code
`retarget()` from `@domcast/player/extras`).** Both rewrite the recording itself
(`domcast_format::retarget_document`: the viewport size in meta, top-level keyframes and `vp`
events, and the color scheme in meta and top-level keyframes), so the player bundled by
`export -o demo.html --viewport …` needs no extra code. The page lays out live at the new viewport and evaluates
`prefers-color-scheme` for the new scheme. Exact: DOM, CSS, form state. Approximate: recorded
scroll offsets are applied as-is (the content at that offset differs after reflow); the cursor
follows its target element through the `ptr` event's `tx`/`ty` element-relative coordinates where
recorded (`retargetCursor(player)`; `player.cursor()` itself stays at the raw recorded `x`/`y`); canvas/video bitmaps keep their recorded pixels.
Not available for mp4/webm/gif/md export.
```bash
# Auto-inferred export by extension (or --to html|mp4|webm|gif|guide)
domcast export demo.dcast -o demo.html [--template minimal|tour|./my-wrapper.html]
domcast export demo.dcast -o launch.mp4 [--fps 60] [--scale 2] [--wrapper ./my-scene.html]
domcast export demo.dcast -o guide.md   [--crop-pad 48]    # Markdown + crisp element-cropped PNGs

# Freeze one moment as a standalone, offline, script-free HTML page (the DOM itself, not a player)
domcast export demo.dcast --at 3.2s -o page.html [--json]
# -> { "t_ms": 3200, "viewport": [1280, 800], "scroll": [0, 640], "assets_inlined": 12, "approximations": [...] }

# EXPERIMENTAL: replay at another viewport / color scheme (html export only)
domcast export demo.dcast -o demo.html --viewport 390x844 --theme dark          # player bundle
domcast export demo.dcast --at 3.2s -o page.html --viewport 390x844 --theme dark # frozen page

# Local live preview server (auto-reloads on file change while iterating on `patch` or custom wrapper HTML!)
domcast play demo.dcast [--wrapper ./my-scene.html] [--port 4173]

# Install or print the broad agent skill (SKILL.md + references/)
domcast skill install [--target claude|codex|cursor|all]
domcast skill show
```

---

## 3. JavaScript / TypeScript API Design

### 3.1 Layer 1 — Zero-Config Web Component (`<domcast-player>`)
For 1-line embeds in docs, blogs, and READMEs:
```html
<script type="module" src="https://utkarshkanwat.com/domcast/player.js"></script>
<domcast-player src="demo.dcast" controls copy-mode search></domcast-player>
```

### 3.2 Layer 2 — Headless Core (`@domcast/player`, ≤16 KB gzip, 0 deps)
Full programmatic control with zero visual opinion:
```ts
import { createPlayer } from "@domcast/player";

const player = await createPlayer(mountEl, {
  src: "/demo.dcast",       // URL | ArrayBuffer | Uint8Array | Blob
  fit: "contain",           // "contain" | "cover" | "none"
  copyMode: true,           // real DOM text selection & copy when paused
  syncAnimations: true,     // deterministic doc.getAnimations() scrubbing on seek()
});

// Playback & deterministic seeking
await player.seek(4200);
player.play();
player.pause();
await player.playUntil(8500);
player.setRate(1.5);

// Spatial queries — returns BOTH recorded viewport coords AND scaled screen coords relative to mountEl!
const btn = player.rect("#create-btn");   // { x, y, w, h, visible, screen: { x, y, w, h } } | null
const node = player.rect(42);             // by numeric nodeId too
const cur = player.cursor();              // { x, y, screen: { x, y }, down, clicking, targetId, selector }

// In-page styling & per-frame DOM hooks (script-free, sandboxed)
const disposeCss = player.injectCSS(`
  .pricing-card[data-selected] { transition: transform 350ms cubic-bezier(.2,.8,.2,1); transform: scale(1.04); }
`);
const disposeHook = player.onFrame((ms, ctx) => {
  // ctx: { ms, doc, byId(id), query(sel), rect(selOrId), cursor() }
});

// Timeline Ctrl+F & structured event stream
const hits = player.search("webhook");    // [{ ms, nodeId, snippet, rect }]
player.on("click",    (e) => { /* ms, nodeId, selector, label, rect */ });
player.on("navigate", (e) => { /* ms, url, title */ });
player.on("marker",   (e) => { /* ms, name, label, data */ });
player.on("console",  (e) => { /* ms, level, text */ });
player.on("network",  (e) => { /* ms, method, url, status, durMs */ });

const meta = player.meta();               // { durationMs, viewport, pages, clicks, markers, hasAudio }

const doc = player.doc();                 // the decoded (and transformed) document, read-only
// createPlayer(el, { src, transform: (doc) => doc }) rewrites the document before it renders;
// "time" events from playback carry `from` (the time playback advanced from; absent on seek).
player.destroy();
```

**Optional add-ons (`@domcast/player/extras`, ~0.65 KB gzip; core pays nothing).** They attach
through the general hooks above (`doc()`, `on("time")`, `rect()`, `transform`):
```ts
import { annotations, retarget, retargetCursor } from "@domcast/player/extras";

// Annotations track (data only; nothing is painted)
const track = annotations(player);
track.list();                             // [{ id, t, dur?, kind, text, target?, meta? }] sorted by t
track.on((a) => { /* once when playback passes a.t (not on seek) */ });

// EXPERIMENTAL: replay at another viewport / color scheme (layout reflows live; see §2.4)
const retargeted = await createPlayer(el, { src, transform: retarget({ viewport: { w: 390, h: 844 }, colorScheme: "dark" }) });
const cursor = retargetCursor(retargeted).cursor(); // follows the target element via ptr tx/ty
```
**Why `rect().screen` + `cursor().screen` matter:** Developers and agents can position any React/Tailwind tooltip, pulsing hotspot, spotlight mask, or cursor follower directly over a responsively resized player with **zero scale/offset math**.

### 3.3 Layer 3 — Thin Ecosystem Adapters (15–30 Lines Each)
1. **Remotion (`@domcast/remotion`):**
   ```tsx
   import { Domcast } from "@domcast/remotion";
   // Automatically binds useCurrentFrame() + delayRender()/continueRender() + doc.fonts.ready -> player.seek(ms)
   <Domcast src={staticFile("app.dcast")} injectCSS={...} onFrame={(ms, ctx) => ...} />
   ```
   Eliminates Remotion's #1 gotcha (blank frames or fallback-font flicker during headless render).
2. **Playwright (`@domcast/playwright`):**
   ```ts
   import { attachDomcast } from "@domcast/playwright";
   const cast = await attachDomcast(page, { trace: true });
   // ... drive normal multi-page Playwright actions ...
   await cast.mark("checkout-complete");
   await cast.save("checkout.dcast");
   ```
3. **React (`@domcast/react`):**
   `useDomcast(src)` hook exposing reactive `{ ref, ms, playing, meta, cursor, activeMarker, play, pause, seek, playUntil, rect }`.

---

## 4. `domcast render` Protocol (Rendering ANY Custom Wrapper to 60fps MP4)

Any user HTML/React/Tailwind/GSAP/Remotion page can render cleanly to deterministic 60fps 4K MP4 with `domcast export demo.dcast -o out.mp4 --wrapper scene.html --fps 60`:
- `domcast` loads `scene.html` in headless Chrome and calls a single standard window hook if present:
  ```js
  window.__domcastRender = async (ms) => {
    await player.seek(ms);
    // update your own camera zoom, spotlight, tooltip, 3D tilt, titles for timestamp `ms`!
  };
  ```
- If no custom hook is defined, `domcast` drives the `<domcast-player>` on the page directly via `seek(ms)`.
- Headless Chrome captures exact lossless frames at `t = 0, 1000/fps, 2000/fps, ...` and pipes straight into `ffmpeg` (plus muxes the optional Opus audio track cleanly). Zero dropped frames, zero real-time jitter, works for **both** vanilla HTML wrappers and complex animated launch videos!

---

## 5. Broad Agent Skill (`skills/domcast/`)

Installed via `domcast skill install` (or `npx skills add ukanwat/domcast`):
```
skills/domcast/
├── SKILL.md                      # Concise decision tree, CLI cheatsheet, exit codes, token-saving rules
└── references/
    ├── interactive-demos.md      # Multi-page recording + patch/redact + custom guided-tour HTML/React
    ├── animated-videos.md        # Custom camera zoom, in-page injectCSS animations, Remotion/cinetic, 60fps MP4 render
    ├── docs-and-guides.md        # Standalone .html embeds, copyable/Ctrl+F players, Markdown SOP generation
    └── agent-debugging.md        # Inspecting user bug .dcast files (summary -> --at -> --diff -> --to-playwright) & recording UI proof
```
