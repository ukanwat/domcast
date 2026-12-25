# Export, play, verify, and the player

## `export`

The format follows the output extension, or `--to html|mp4|webm|gif|md`.

| Output | What it is | Flags |
|---|---|---|
| `.html` | one file: the player, `media.min.js` and the recording inlined; opens offline | `--title`, `--autoplay`, `--loop`, `--copy-mode`, `--no-controls`, `--no-search`, `--wrapper page.html` |
| `.html` with `--at <t>` | one moment as a static, script-free page (the DOM itself, not a player) | experimental `--viewport WxH`, `--theme light\|dark` |
| `.mp4`, `.webm`, `.gif` | rendered frame by frame in headless Chrome, encoded by `ffmpeg` (must be on PATH) | `--fps` (30), `--size WxH`, `--dpr`, `--wrapper scene.html` |
| `.md` | a step per navigation and click, each with a PNG in `<name>_assets/` cropped around the clicked element | `--crop-pad` (48) |

- `--wrapper` for video: domcast loads your page and calls `window.__domcastRender(ms)` for each
  frame if the page defines it, else seeks the page's `<domcast-player>`.
- `--wrapper` for `.html`: your page becomes the output, with the player and recording injected
  (`{{DOMCAST_SRC}}` and `{{DOMCAST_TITLE}}` are substituted). Its local `<script src>` and
  stylesheet files are inlined too (a missing one is an error), as for video.
- `play --browser --wrapper page.html` serves the page's directory beside `/player.min.js` and
  `/recording.dcast`, so the page that plays there exports the same (see `examples/`).
- `--at` output reports `{t_ms, viewport, scroll, assets_inlined, approximations}`;
  `approximations` lists what a page without script can't restore (inner scroll positions,
  selection, modal `::backdrop`).

## `play`

```bash
domcast play run.dcast                       # native window on the OS webview; no server, no network
domcast play a.dcast b.dcast --start 4200 --copy
domcast play run.dcast --browser --open      # serve it to your browser on :4173
domcast play run.dcast --browser --watch --wrapper page.html   # reload when the file or wrapper changes
```

## `verify`

```bash
domcast verify run.dcast --json                      # structure + sanitization
domcast verify run.dcast --browser --json            # also replay in headless Chrome
domcast verify run.dcast --browser --player ./player.min.js   # with the player bundle you ship
domcast verify --live https://example.com --duration 3s --json
```

`--browser` reports broken images, failed fonts, console and page errors, seek latency, play vs
seek state checks, and whether every pixel tile shows its recorded pixels. `--live` records the
URL (or `--cdp` tab) and checks that the replay reproduces the page's final DOM.

## The player (`@domcast/player`)

```html
<script src="player.min.js"></script>
<domcast-player src="run.dcast" controls copy-mode search></domcast-player>
```

`player.min.js` is at most 16 KB gzipped. Keep `media.min.js` next to it: it's loaded only for
recordings with pixel tiles, synced media and audio tracks, recorded animations and transitions, a top layer (modal dialogs, popovers) or `content-visibility: auto` boxes. The replay
runs in a sandboxed iframe with no scripts and no network; clicked links are reported, not followed.

`<domcast-player src="run.dcast" steps>` is a click-through demo: it waits before each recorded click
until the highlighted element is clicked. Host `steps.min.js` next to `player.min.js`
(`play --browser --wrapper` serves it, `.html` exports of a wrapper include it). Step text comes
from `annotate add --at <click time> --text` or a marker's `--label`.

```ts
import { createPlayer } from "@domcast/player";
const player = await createPlayer(el, { src: "run.dcast", fit: "contain" });
await player.seek(4200);
await player.playUntil(8500);
player.rect("#buy");              // { x, y, w, h, visible, screen } | null
player.cursor();                  // { x, y, screen, down, … }
player.search("total");           // [{ ms, nodeId, snippet, rect }]
player.injectCSS(".x { outline: 2px solid red }");   // returns a dispose function
player.onFrame((ms, ctx) => {});  // ctx: { ms, doc, byId, query, rect, cursor }
player.on("click", (e) => {});    // also link, navigate, marker, console, network, state, time
player.meta();                    // { durationMs, viewport, pages, clicks, markers, … }
```

`@domcast/player/extras` adds `annotations(player)`, `retarget()` and `retargetCursor()`;
`@domcast/player/live` (experimental) adds `createLivePlayer(el, { src: "ws://…" })` with `liveStats()`.
`@domcast/react` (`useDomcast`) and `@domcast/remotion` (`<Domcast>`) wrap the same API.

## Examples

```bash
# A shareable single file
domcast export run.dcast -o run.html --title "Checkout flow"

# A GIF for a pull request, 12 fps at 800 px wide
domcast export run.dcast -o run.gif --fps 12 --size 800x500

# The page as it was at 3.2 s, as static HTML (selectable text, no script)
domcast export run.dcast --at 3.2s -o moment.html --json

# A Markdown page of the recorded steps
domcast export run.dcast -o steps.md

# A video of your own page around the player (it defines window.__domcastRender)
domcast export run.dcast -o scene.mp4 --wrapper scene.html --fps 60
```
