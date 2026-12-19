# domcast

Screen recordings you can edit like code.

![A domcast recording of a small todo app, exported to GIF by domcast itself](docs/media/demo.gif)

<sub>That GIF was made by <code>domcast export todo.dcast -o demo.gif</code>. The recording itself is a 6 KB file you can
scrub, select text in, and search on the <a href="https://utkarshkanwat.com/domcast/">project page</a>.</sub>

domcast records a web page as the page itself (DOM, CSS, fonts, images) instead of pixels. You get one
self-contained `.dcast` file that plays in any browser, and you can search it, inspect it from the
command line, patch its contents, and cut its timeline. I think of it as the SVG of screen recordings.

## Try it

```sh
cargo install --git https://github.com/ukanwat/domcast domcast-cli
domcast rec demo.dcast https://news.ycombinator.com --headed     # browse, Ctrl+C to stop
domcast export demo.dcast -o demo.html                           # one file, opens anywhere
```
<!-- TODO(release): swap the install line for binaries / crates.io once published -->

Recording needs Chrome or Chromium installed. Playback is plain browser JavaScript.
<!-- TODO(verify): test playback in Firefox and Safari, then say so here -->

## What's in the box

The CLI is one Rust binary. Every command has `--json`, keeps progress off stdout, and uses fixed exit codes.

| | |
|---|---|
| [`rec`](site/src/content/docs/docs/cli/rec.md), `start` / `mark` / `stop` | record a page in a Chrome it launches, one you attach to (`--cdp`), or around a command (`-- cmd`) |
| [`play`](site/src/content/docs/docs/cli/play.md) | open recordings in a native window on the OS webview (`--browser`: local preview server) |
| [`inspect`](site/src/content/docs/docs/cli/inspect.md) | summary, DOM at a moment (`--at`), diff between moments, [search](site/src/content/docs/docs/cli/search.md), assets, console/network traces, a Playwright test |
| [`diff`](site/src/content/docs/docs/cli/diff.md) | what changed between two recordings or two moments, matched by element identity |
| [`annotate`](site/src/content/docs/docs/cli/annotate.md) | data-only notes, chapters and callouts on the timeline |
| [`patch`](site/src/content/docs/docs/cli/patch.md) | rewrite or redact text, nodes, attributes, inputs and traces across the whole file; `--verify-no-pii` |
| [`edit`](site/src/content/docs/docs/cli/edit.md), [`concat`](site/src/content/docs/docs/cli/concat.md) | trim, cut, speed, compress idle time, audio; join files |
| [`export`](site/src/content/docs/docs/cli/export.md) | standalone `.html`, `.mp4`, `.webm`, `.gif`, Markdown guide, or one moment frozen as static HTML (`--at`) |
| [`verify`](site/src/content/docs/docs/cli/verify.md) | check a file, replay it in headless Chrome, or compare a live page with its replay |
| `opt` | dedupe assets, WebP images, subset fonts, rebalance keyframes |
| [`mcp`](site/src/content/docs/docs/cli/mcp.md), `skill` | the same tools over MCP, and a SKILL.md for agents |

Canvas, WebGL and MSE video have no DOM, so they're recorded as VP9 video tiles cut from Chrome's own
compositor. Video and audio with a real file play the file in sync.

<!-- TODO(merge): add a row once merged and checked against --help:
  - live streaming, `domcast live` / `rec --stream` (w25-stream): built on top of the same format. A stream is
    the file's event sequence sent as it's produced, so you can watch a session live and take over the browser.
-->

The player, [`@domcast/player`](site/src/content/docs/docs/player.mdx), is under 15 KB gzipped and has no dependencies. Drop in the element:

```html
<script src="player.min.js"></script>
<domcast-player src="demo.dcast" controls copy-mode search></domcast-player>
```

or drive it from code: `seek`, `play`, `playUntil`, `search`, `rect`, `cursor`, `injectCSS`, `onFrame`, and events.
Ship `media.min.js` next to it; it loads only for recordings with video tiles or synced media.

In JavaScript, [`@domcast/core`](site/src/content/docs/docs/core.mdx) is the CLI's own Rust code compiled to
WebAssembly (inspect, search, diff, patch, redact, edit, concat, verify, opt), with the same output as
`domcast … --json`. [`@domcast/engine`](site/src/content/docs/docs/engine.mdx) is the recorder itself in
WebAssembly, behind any CDP connection; `@domcast/playwright` and the Chrome extension record through it.

## Why not a video?

A video is pixels. You can't select the text, search for a word, ask which element was clicked, or fix a
typo without re-recording, and it goes soft when you zoom. The todo recording above is 6 KB as a `.dcast`.
The same recording exported by domcast is 70 KB as a 24 fps 1000×640 MP4 and 70 KB as an 800×512 GIF. When you do
need pixels, that's what `domcast export` is for.

## Why not rrweb?

[rrweb](https://github.com/rrweb-io/rrweb) runs a script inside the page that serializes the DOM and its
changes. That's the right design for recording your own users in production. domcast records from outside
the page instead, through Chrome's DevTools protocol:

- **The engine is the source of truth.** DOM, styles and shadow roots are read from Chrome itself, and the
  bytes of the images and fonts the page actually loaded go into the file. Each recording is replayed against
  the engine's final DOM when it stops, and `domcast verify --live` checks a replay against the live page.
- **One portable file.** No external CSS or font URLs to rot. It still opens next year, offline.
- **Nothing runs on replay.** The player mounts the recording in a sandboxed iframe with a strict CSP: no
  page scripts, no network.
- **It records any page you can open**, including ones you don't control, without adding anything to them.

## For agents

I expect agents to do most of the recording, inspecting and editing, and people to watch and share what
comes out. So the agent surface is the main one:

```json
{
  "mcpServers": {
    "domcast": { "command": "domcast", "args": ["mcp"] }
  }
}
```

MCP tools: `record_start`, `record_mark`, `record_stop`, `inspect`, `search`, `patch`, `export`. Results are
the CLI's `--json` output. `domcast skill install` puts a SKILL.md cheatsheet into Claude Code, Codex,
Cursor or Antigravity.

An agent can read a recording without watching it:

```text
$ domcast inspect todo.dcast --at 7.0s
@7.00s http://127.0.0.1:8731/ (1000x640)
- main "todos A tiny local app, recorded with domcast. …" [node=n24]
  - heading "todos" [node=n26]
  - form "Add" [node=n2]
    - textbox "What needs doing?" value="" [node=n3]
    - button "Add" [node=n40]
  - list "…" [node=n44]
    - listitem "Write the format spec docs" [node=n117]
      - checkbox checked=true [node=n118]
…
```

## Examples

- [site/](site/) is the project page and the docs (Astro + Starlight). Its recordings are made by [site/recordings/make.sh](site/recordings/make.sh):
  a local app plus Hacker News, text.npr.org and danluu.com, driven by Playwright over the CDP endpoint that
  `rec -- cmd` provides.
- [examples/minimal-player](examples/minimal-player/), [guided-tour](examples/guided-tour/),
  [scroll-hero](examples/scroll-hero/) and [remotion-demo](examples/remotion-demo/) are small pages built on
  the player API.

## Limits

- Recording is Chromium-only (Chrome, Chromium, or anything that exposes CDP).
- DRM-protected video can't be captured. Canvas is stored as image snapshots, not as DOM.
- A replay is a document, not the app. Page scripts don't run, so you can't click into a recording and keep
  using it.
- Anything the page never loaded while recording (an image that was never scrolled into view, say) isn't
  in the file.
- Native media controls aren't shown. A video replays as its frames, with its sound and its recorded
  position, but the browser's play bar is browser chrome, not page content, and it isn't recorded.

## Docs

The docs live at [utkarshkanwat.com/domcast/docs](https://utkarshkanwat.com/domcast/docs/) (source in
[site/src/content/docs](site/src/content/docs/docs/)): getting started, one page per command, the
[player](site/src/content/docs/docs/player.mdx), agents, and more. The format is specified
in [SCHEMA.md](SCHEMA.md) and the design is in [DESIGN.md](DESIGN.md).
<!-- TODO(merge): link STREAM.md (lands with w25-stream) -->

## License

MIT. domcast is a personal project by [Utkarsh Kanwat](https://utkarshkanwat.com).
