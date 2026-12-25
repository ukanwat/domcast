# `domcast` CLI and JS API

What the `domcast` binary and the JS packages do, and the rules every command follows. Each
command's flags are listed by `domcast <command> --help`; the site's CLI pages include that
output verbatim (`site/scripts/gen-docs.py`), and `crates/domcast-cli/tests/doc_flags.rs` fails
if any doc in the repo names a command or flag the binary doesn't have.

---

## 1. Rules every command follows

1. **stdout is data, stderr is progress.** With `--json` (or `DOMCAST_FORMAT=json`, or
   `format = "json"` in the config) stdout is one JSON document and nothing else. Progress,
   warnings and truncation notices go to stderr.
2. **Fixed exit codes:**
   - `0` success
   - `2` bad arguments: a flag value, CSS selector or timestamp range
   - `3` not found: input file, node id, selector match, session
   - `4` the output exists (pass `--force`, a new `-o`, or `--in-place`)
   - `5` browser/CDP failure or timeout (retryable)
   - `6` a policy check failed (`--verify-no-pii`)
3. **Errors say what to do next.** Under `--json`:
   ```json
   {
     "ok": false,
     "error": {
       "code": "SELECTOR_NOT_FOUND",
       "message": "Selector '#nope' matched 0 nodes at 4.20s in todo.dcast",
       "hint": "Inspect the full tree without --selector to find valid elements.",
       "next_commands": ["domcast inspect todo.dcast --at 4.2s"],
       "retryable": false
     }
   }
   ```
   `next_commands` is there when there is an obvious next command.
4. **No prompts, no silent overwrites.** Commands that write a `.dcast` take `-o out.dcast` or
   `--in-place` and refuse to replace an existing file without `--force`. `opt`, `patch`, `edit`
   and `annotate` have `--dry-run`.
5. **Output sized for a context window.** `inspect` prints a short summary by default, and `--at`
   prints a compact accessibility-style tree (`--depth 6`, `--max-chars 8000`) with a stderr
   notice when it truncates. `--selector`, `--around n42` and `--raw-html` drill down.
6. **Config.** Flags win over the config file. The file is `--config <path>`, else
   `./domcast.toml`, else `domcast/config.toml` in the user config directory
   (`~/.config` on Linux, `~/Library/Application Support` on macOS). Keys: `viewport`, `dpr`,
   `color_scheme`, `format`, `webp_quality`, `keyframe_every`, `cdp`, `trace`.

---

## 2. Commands

### 2.1 Record: `rec`, `start`, `mark`, `stop`, `repair`

```bash
# Launch Chrome (headless unless --headed) and record until Ctrl+C or --duration
domcast rec demo.dcast https://example.com --viewport 1280x800 [--trace] [--duration 30s] [--headed]

# Attach to a browser that's already running (Playwright, BrowserOS, your own Chrome)
domcast rec demo.dcast --cdp 9222 [--target "localhost:3000"]
domcast rec demo.dcast --cdp ws://127.0.0.1:9222/devtools/browser/...

# Record while a command runs; it gets DOMCAST_CDP_URL and the recording stops when it exits
domcast rec demo.dcast http://localhost:3000 -- node drive.mjs
```

`--trace` adds console and network events (authorization and cookie headers stripped).
`--opt` runs `opt` at stop. `--audio <file>` attaches an audio track. `--redact rules.json`
applies `patch --spec` rules to the file (and to a stream, §2.6). A page that fails to load is
exit 5 unless `--allow-error-pages`. A URL that isn't http(s) (`file://`, `data:`, ...) is
refused unless `--allow-any-scheme`, because its content would go into a shareable file.

When a recording stops, domcast replays it against the browser's final DOM and reports the
result as `self_check` (`expected_nodes`, `replayed_nodes`, `structure_match`, `text_match`).
`rec` and `stop` save the file either way and exit 6 (`CAPTURE_NOT_FAITHFUL`) if it is not what the
page showed: the self check failed, a state was read late or missed (`capture`), or a file is
lacking (`lost_assets`).

Attaching to a page that is already open (`rec --cdp`, `start --cdp`) records what recording it
from its navigation would, fonts and media included. A file the page shows that the browser can't
give again (e.g. a one-time URL marked `no-store`) is listed in `lost_assets` with the reason; the
recording is saved, and `rec` and `stop` exit 6.

**Background sessions**, for callers that can't hold a process open:
```bash
domcast start https://example.com --json          # {"ok":true,"session":"s1","pid":…,"control_port":…}
domcast mark top --label "Front page" --json      # {"ok":true,"name":"top","t_ms":3089}
domcast stop -o example.dcast --json              # {"ok":true,"file":…,"bytes":…,"duration_ms":…,"pages":…,"clicks":…,"markers":…,"assets":…}
```
`start` takes the same `--cdp`/`--target`/`--viewport`/`--trace` flags as `rec`. `mark` takes
`--label`, `--selector` and `--data <json>`. `stop` takes `-o`, `--opt` and `--verify`. All
three take `--session <id>` when more than one session runs.

**A killed recorder loses at most its last moments.** While it records, `rec -o demo.dcast`
journals the recording to `demo.dcast.journal` (a background session: `<sessions dir>/<id>.dcast.journal`):
the events and assets as a live stream would send them, already redacted with the `--redact`
rules. A normal stop writes `demo.dcast` and removes the journal. After a kill (`SIGKILL`, an
agent's timeout, a crash), recover it:
```bash
domcast repair demo.dcast.journal [-o demo.dcast] [--json]
# -> { "ok": true, "file": "demo.dcast", "recovered": { "complete": false, "events": 412, "end_ms": 9870, ... } }
```
The recovered file passes `domcast verify` (or nothing is written). Its redaction is the
stream's (each event as it was made), not the whole-recording pass a normal stop runs. `rec`
refuses to start over a journal left at its output (`OUTPUT_EXISTS`, exit 4) unless `--force`.

### 2.2 Change the file: `opt`, `patch`, `edit`, `concat`

These write a new file (`-o`) or `--in-place`. `opt`, `patch` and `edit` take `--dry-run --json`.

```bash
# Dedupe assets, PNG -> WebP where it's lossless-safe, subset fonts, rebalance keyframes
domcast opt raw.dcast -o demo.dcast [--webp-quality 82] [--keyframe-every 5s] [--no-fonts] [--no-webp] [--strip-provenance]

# Rewrite or redact content at every point in the timeline
domcast patch raw.dcast -o clean.dcast \
  --replace "real@corp.com=alex@example.com" \
  --replace "re:/sk-[A-Za-z0-9]{20,}/=sk-redacted" \
  --redact ".api-key,[data-pii]" \
  --remove ".intercom-launcher,.cookie-banner" \
  --set-attr ".pricing-card@data-featured=true" \
  --insert "#toolbar@append=<button class='btn'>Share</button>" \
  --add-css mock.css \
  --from 2.0s --to 6.5s \
  --verify-no-pii
# --verify-no-pii: exit 6 if an email, JWT, API key or card number is left (this run's own
# replacements don't count)

# Timeline edits; nothing is re-encoded
domcast edit demo.dcast -o tight.dcast \
  --trim 0.8s..16.0s \
  --cut 4.0s..6.2s \
  --compress-idle 1.5s \
  --speed 1.25x \
  --speed 8.0s..11.0s=2.5x

# Join recordings in order
domcast concat part1.dcast part2.dcast -o full.dcast
```

**`opt`** never makes a file bigger: a size-only transform (keyframes, packing `data:` URLs) is
kept only when the file is smaller with it; if nothing helps, the input is written byte for
byte (`kept_input`). Fonts are subset only when no table that affects rendering
(GSUB/GPOS/kern, variations) would be lost. PNGs become lossless WebP only when opaque and plain
sRGB (identical pixels in Chrome); JPEGs stay.

**`edit`**: `--compress-idle T` shortens every pause longer than T to a third of T, at most
0.5 s. `--audio <file> [--audio-offset 1s]` adds a track and `--mute` strips them.

**`patch`** ops: `--replace` (plain or `re:/pattern/flags`), `--set-text "sel=value"`,
`--set-attr "sel@attr=value"`, `--insert "sel@position=html"`, `--add-css file`, `--remove`,
`--redact`, `--blur`, `--redact-regex`. Limit them in
time with `--range`/`--from`/`--to`, or list them in a JSON file with `--spec`. `--blur` is
`--redact` plus `filter: blur(6px) !important` in the matched element's inline style (`"blur": true`
on a spec's `redact` op), written into the recording, so every player and export shows it.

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
A field is a place in the page, not a node: when the page replaces a text node on every key
(`el.textContent = v`) or renders its markup again (`innerHTML`), what it puts where it took
something of the same kind away is the same field. (So the text a mirror showed before the typing,
such as "Your email", goes too.) Copies elsewhere go as well: a field set to what a secret form
value holds at that moment, or to a start of it (any length), and, anywhere in the file, a start of 4
characters or more of a secret that was typed, as a word of its own ("No results for jane.do", a
request URL, the title). A title, click label or log line that repeats what a secret field said
goes at any length. Other shorter starts are left where nothing ties them to the secret: "j" or
"Jan" is ordinary text. In stylesheets and SVG only quoted strings and text count, and `class`,
`id` and other layout attributes are left alone.
Without a selector, rules also cover console and network traces, markers, page titles and URLs,
navigation, stylesheets and annotation text. Matching sees one normalised view of every string,
shared with `--verify-no-pii`: the raw string, HTML character references decoded,
percent-decoding (repeated, and with `+` as a space), and each path segment, query key/value and
fragment of URL-shaped values. `--verify-no-pii` fails (exit 6) if any normalised view of any
string in the file matches an email, JWT, API key or card number, or one of the run's own text
patterns (text the run itself wrote, such as the `--replace` value, is not counted: only an exact
match of it, so any other address still fails), or if a field is redacted at one moment and not at another (kind `partial`): it finds
secret fields with the code `patch` uses. What no text rule can see: pixels (a canvas or video
that draws the text; use `--redact` with a selector), a value that never became a match (typing
abandoned half way), and a value spread over several elements (one box per digit).

**`--insert "sel@append=<html>"`** adds new UI (also `prepend`, `before`, `after`; from a file:
`"sel@append=$(cat panel.html)"`). It means `insertAdjacentHTML` on every element the selector
matches, held at every moment: the HTML is parsed for the element it goes into, stays in place when
the page re-renders around it, comes back when a matching element does, and with `--range` is there
from the range's start to its end. Elements inside iframes don't match. `--add-css mock.css` is
`--insert "head@append=<style>…</style>"` with the file's text; the CSS sees the page's own
variables, classes and fonts. What is inserted must be self-contained: images as `data:` URLs
(anything a replay would have to fetch is an error), and scripts and event handlers are dropped.
Insert before `domcast opt`: opt keeps only the glyphs the recording shows, so new text may fall
back to another font. `insert` runs on finished files in the CLI, not in `rec --redact`, live streams or
`@domcast/core`.

**`patches.json`** (`patch --spec`, and `rec --redact`):
```json
{
  "ops": [
    { "op": "redact",  "selector": ".api-key, [data-pii]", "placeholder": "••••-••••" },
    { "op": "replace", "match": "re:/\\$[0-9,]+\\.\\d{2}/", "with": "$48,920.00" },
    { "op": "remove",  "selector": ".toast-notification" },
    { "op": "set",     "selector": ".plan-pro", "attr": "data-highlight", "value": "true", "range": [3000, 7500] },
    { "op": "insert",  "selector": "#toolbar", "position": "append", "html": "<button>Share</button>" }
  ]
}
```

### 2.3 Read the file: `inspect`, `diff`, `annotate`

```bash
# Summary: pages, clicks with node ids, selectors and accessible names, console errors, failed requests, markers
domcast inspect bug.dcast [--json] [--fields meta,pages,clicks,errors,network,markers,stats]

# The DOM at a moment, as an accessibility-style tree with node ids
domcast inspect bug.dcast --at 4.2s [--selector "#modal"] [--around n42] [--depth 6] [--max-chars 8000] [--boxes] [--styles] [--raw-html]
# Example output (the todo app):
#   @7.00s http://127.0.0.1:8731/ (1000x640)
#   - main "todos A tiny local app, recorded with domcast. …" [node=n24]
#     - heading "todos" [node=n26]
#     - form "Add" [node=n2]
#       - textbox "What needs doing?" value="" [node=n3]
#       - button "Add" [node=n40]

# What changed between two moments
domcast inspect bug.dcast --diff 3.9s..4.3s [--json]

# Text search across every state in the timeline
domcast inspect bug.dcast --search "Internal Server Error" [--json]

# Asset table, recorded console/network (rec --trace), a Playwright test of the recorded interactions
domcast inspect bug.dcast --assets [--json]
domcast inspect bug.dcast --console [--json]
domcast inspect bug.dcast --network [--json]
domcast inspect bug.dcast --to-playwright [-o repro.spec.ts]

# Two recordings (or two moments of one), element by element; final states by default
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
# Data-only annotations (-o out.dcast or --in-place; --dry-run)
domcast annotate demo.dcast add --at 3.2s [--dur 2s] [--kind note|chapter|callout] --text "Click Save" \
  [--target n42 | --selector "#save"] [--id step-2] [--meta '{"step":2}'] --in-place
domcast annotate demo.dcast list [--kind chapter] [--range 1s..5s] [--json]   # -> { "annotations": [...] }
domcast annotate demo.dcast rm a1 a3 --in-place
# `inspect` lists annotations in its summary. Exit 2: bad kind/time/selector/--meta JSON,
# duplicate id, or neither -o nor --in-place; 3: --target node not present at --at, unknown id; 4: -o exists.
```

### 2.4 Export, play, check: `export`, `play`, `verify`

```bash
# Picked by the output extension, or --to html|mp4|webm|gif|md
domcast export demo.dcast -o demo.html [--title "Demo"] [--autoplay] [--loop] [--copy-mode] [--no-controls] [--no-search] [--wrapper ./page.html]
domcast export demo.dcast -o demo.mp4 [--fps 60] [--size 1280x720] [--dpr 2] [--wrapper ./scene.html]
domcast export demo.dcast -o demo.gif --fps 12 --size 800x512
domcast export demo.dcast -o steps.md [--crop-pad 48]

# One moment as a standalone, offline, script-free HTML page (the DOM itself, not a player)
domcast export demo.dcast --at 3.2s -o page.html [--json]
# -> { "t_ms": 3200, "viewport": [1280, 800], "scroll": [0, 640], "assets_inlined": 12, "approximations": [...] }

# EXPERIMENTAL: replay at another viewport / color scheme (html export only)
domcast export demo.dcast -o demo.html --viewport 390x844 --theme dark
domcast export demo.dcast --at 3.2s -o page.html --viewport 390x844 --theme dark
```

**Markdown** (`.md`) is a page of steps, one per navigation and recorded click, each with a PNG
in `<name>_assets/`, cropped around the clicked element (`--crop-pad`).

**Video and GIF** are rendered frame by frame in headless Chrome (`seek(ms)` at `t = 0, 1000/fps,
2000/fps, …`) and piped to `ffmpeg`, which must be on `PATH` (MP4: H.264 CRF 20; WebM: VP9
CRF 30). `--wrapper <page.html>` renders your own page around the player instead: domcast calls
`window.__domcastRender(ms)` if the page defines it, otherwise it seeks the page's
`<domcast-player>`. For `.html` export, the wrapper becomes the page, with the player and the
recording injected (`{{DOMCAST_SRC}}` and `{{DOMCAST_TITLE}}` are substituted). A wrapper and
its local files go together: every export inlines the wrapper's local `<script src>` and
`<link rel="stylesheet">` files (relative, or absolute from the wrapper's directory; one level, a
script's own `import`s aren't followed), and a missing one is an error. Pages that load the
player with `<script src="/player.min.js">` and the recording from `/recording.dcast` (or
`window.__DOMCAST_DATA_URL__`, set in `.html` exports) run the same under `play --browser` and in
every export; the examples in `examples/` do.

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
# A native window on the OS webview, one per file (no server, no network)
domcast play demo.dcast more.dcast [--start 4200] [--autoplay] [--loop] [--copy] [--size 1280x800]

# Or serve one recording to your browser; --watch reloads when the file or wrapper changes
domcast play demo.dcast --browser [--port 4173] [--open] [--watch] [--wrapper ./page.html]

# Structure and sanitization; --browser also replays it in headless Chrome
domcast verify demo.dcast [--browser] [--player ./public/player.min.js] [--json]
# Record a page and check that replaying the recording gives back its final DOM
domcast verify --live https://example.com [--duration 3s] [--json]
```

`play --browser` serves the wrapper (or a default page) at `/`, the player at `/player.min.js`
(`/media.min.js` and `/steps.min.js` too), the recording at `/recording.dcast`, and every other path from the
wrapper's directory (never outside it; nothing else without `--wrapper`). Builds without
the `viewer` cargo feature always use `--browser`.

### 2.5 Agents: `mcp`, `skill`

`domcast mcp` serves these commands as MCP tools over stdio: `record_start`, `record_mark`,
`record_stop`, `inspect`, `diff`, `annotate`, `search`, `patch`, `export`. Each tool result is
the CLI's `--json` output. Arguments are data, never flags (a value may not start with `-`),
and file paths stay inside `DOMCAST_MCP_ROOT` (default: the server's working directory).

```bash
domcast skill install [--agent claude|codex|cursor|agy|all] [--dir <path>]
domcast skill show
```

The skill (`skills/domcast/`) is compiled into the binary, so `skill install` writes the copy
that matches the CLI you run.

### 2.6 Experimental: live streaming (`rec --stream`, `live`, `play ws://…`)

Experimental and not part of the v1 feature set: it may change or go away. These commands refuse to
start (exit 2, code `EXPERIMENTAL`) unless you add `--experimental` to the command or set
`DOMCAST_EXPERIMENTAL=1`. No MCP tool starts a stream.

```bash
domcast rec https://example.com --experimental --stream          # 127.0.0.1:4174; prints ws://…/?t=<token>
domcast rec https://example.com --experimental --stream 0.0.0.0:4174 --token T -o run.dcast
domcast rec https://example.com --experimental --stream --control-token C   # a viewer with C may take over
domcast play --experimental 'ws://127.0.0.1:4174/?t=TOKEN'      # watch a stream in the browser
domcast live https://example.com --experimental                # a headless browser you drive from a tab
```

A stream is the file's event sequence sent over a WebSocket as it's produced. `-o` also saves
the recording, and the file is the same as without `--stream`. Every viewer needs the token
(random and printed unless `--token`). A browser page may connect only from the stream's own
host or from an origin passed with `--allow-origin`; behind a proxy that gives each port its own
host (a sandbox preview URL), `domcast live` needs `--allow-origin` with its viewer page's origin.
STREAM.md has the protocol and its limits.

---

## 3. JavaScript packages

### 3.1 `<domcast-player>`

```html
<script src="player.min.js"></script>
<domcast-player src="demo.dcast" controls copy-mode search></domcast-player>
```

Attributes: `src`, `controls`, `copy-mode`, `search`, `fit` (`contain` | `cover` | `none`),
`autoplay`, `loop`, `rate`, `steps`. The element exposes the API below as `element.player`. Put
`media.min.js` next to `player.min.js`: it's loaded only for recordings with pixel tiles,
synced media and audio tracks, recorded animations and transitions, a top layer (modal dialogs,
popovers) or `content-visibility: auto` boxes. `player-live.min.js` is `player.min.js` plus the
experimental live mode (`src="ws://…"`, §2.6).

With no height set, the element is as wide as its container and as tall as the recording's shape
makes it, plus its bar. Set a height and the replay fits inside.

`steps` makes it a click-through: it waits before each recorded click with the element highlighted,
and clicking that element plays on to the next. It needs `steps.min.js` next to `player.min.js`; without it
the element logs an error, fires `error` and shows its controls. `play --browser --wrapper` serves it and
`.html` exports of a wrapper include it. A step's text is the last
annotation, or else the last marker label, after the previous click and up to its own. Events:
`step` (`detail`: `{ index, count, ms, nodeId?, text? }`) and `finish`.

### 3.2 `@domcast/player`

`player.min.js` is at most 16,384 B gzipped (the build fails above that). On its own it plays
recordings with none of the above; the others also load `media.min.js` (what it carries is
listed in 3.1).

```ts
import { createPlayer } from "@domcast/player";

const player = await createPlayer(mountEl, {
  src: "/demo.dcast",       // URL | ArrayBuffer | Uint8Array | Blob | decoded document
  fit: "contain",           // "contain" | "cover" | "none"
  copyMode: true,           // selectable text when paused
  syncAnimations: true,     // CSS animations follow seek()
});

await player.seek(4200);
player.play();
player.pause();
await player.playUntil(8500); // like seek(): resolves once that frame is complete
player.setRate(1.5);

// Boxes in recorded viewport coordinates, plus `screen` relative to mountEl
const btn = player.rect("#create-btn");   // { x, y, w, h, visible, screen: { x, y, w, h } } | null
const node = player.rect(42);             // by node id
const cur = player.cursor();              // { x, y, screen: { x, y }, down, … }

const disposeCss = player.injectCSS(".card { outline: 2px solid red }");
const disposeHook = player.onFrame((ms, ctx) => {
  // ctx: { ms, doc, byId(id), query(sel), rect(selOrId), cursor() }
});

const hits = player.search("webhook");    // [{ ms, nodeId, snippet, rect }]
player.on("click", (e) => {});            // also: link, navigate, marker, console, network, state, time
const meta = player.meta();               // { durationMs, viewport, colorScheme, title, url, pages, clicks, markers, … }
const doc = player.doc();                 // the decoded (and transformed) document, read-only
// createPlayer(el, { src, transform: (doc) => doc }) rewrites the document before it renders.
player.destroy();
```

**`@domcast/player/extras`** (the core pays nothing for it) attaches through the hooks above:
```ts
import { annotations, retarget, retargetCursor } from "@domcast/player/extras";

const track = annotations(player);
track.list();                             // [{ id, t, dur?, kind, text, target?, meta? }] sorted by t
track.on((a) => { /* once when playback passes a.t (not on seek) */ });

// EXPERIMENTAL: replay at another viewport / color scheme (see §2.4)
const retargeted = await createPlayer(el, { src, transform: retarget({ viewport: { w: 390, h: 844 }, colorScheme: "dark" }) });
const cursor = retargetCursor(retargeted).cursor();
```

**`@domcast/player/live`** (experimental, §2.6): `createLivePlayer(el, { src: "ws://…/?t=TOKEN" })` returns the same
player plus `liveStats()` (`latencyMs`, `bytesPerSec`, `eventsPerSec`, `buffered`, `rttMs`, …).
Once it's imported, `createPlayer` also accepts a `ws://` source.

### 3.3 Other packages

- **`@domcast/core`**: the CLI's Rust code compiled to WebAssembly (inspect, search, diff,
  patch, edit, concat, verify, opt), with the same output as `domcast … --json`.
- **`@domcast/engine`**: the recorder compiled to WebAssembly, behind any CDP transport.
- **`@domcast/playwright`**: `attachDomcast(page, { trace })` → `mark(name)`, `stop()`,
  `save(path)`. It records a Playwright page through `@domcast/engine`.
- **`@domcast/react`**: `useDomcast(src, opts)` → `{ ref, player, ready, ms, playing, meta, cursor, activeMarker, play, pause, seek, playUntil, rect, … }`, and a `<DomcastPlayer>` component.
- **`@domcast/remotion`**: `<Domcast src={…} />`, which seeks the player to Remotion's current frame.
- **`packages/extension`**: a Chrome extension that records through `chrome.debugger` and the
  same engine. **`packages/editor`**: a static page that trims and redacts a file with `@domcast/core`.
