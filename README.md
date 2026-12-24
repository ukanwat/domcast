# domcast

An open format for recording the web.

![A domcast recording of a small todo app, exported to GIF by domcast itself](docs/media/demo.gif)

<sub>That's a 12-second recording of a small todo app, turned into a GIF by <code>domcast export todo.dcast -o demo.gif</code>.
The recording itself, <a href="site/public/rec/todo.dcast">todo.dcast</a>, is 37 KB; the GIF is 45 KB.</sub>

domcast records a web page as the page itself (DOM, CSS, fonts, images) instead of pixels, into one
self-contained `.dcast` file. It plays in any browser with a ~16 KB player, and the CLI can read it,
search it, diff it, patch its contents and cut its timeline, all as text. I think of it as the SVG of
screen recordings.

## Try it

```sh
cargo install --git https://github.com/ukanwat/domcast domcast-cli
domcast rec demo.dcast https://news.ycombinator.com --headed     # browse, Ctrl+C to stop
domcast export demo.dcast -o demo.html                           # one file, opens anywhere
```

Or take a prebuilt binary for macOS or Linux from the
[releases page](https://github.com/ukanwat/domcast/releases): unpack it and put `domcast` on your `PATH`.
The macOS ones aren't signed or notarized, so after a browser download run
`xattr -d com.apple.quarantine domcast` once. The Linux ones need glibc 2.35 or newer, and
the default one won't start without WebKitGTK (`libwebkit2gtk-4.1-0`), which draws `domcast play`'s
window. The `noviewer` one doesn't need it and plays in the browser instead: use that on servers and in containers.

Recording needs Chrome or Chromium. Video and GIF export need `ffmpeg`. The default build compiles
libvpx for canvas/WebGL capture, which needs a C compiler (see [CONTRIBUTING.md](CONTRIBUTING.md)
for that and for slimmer builds).

## Why not a video?

A video is pixels. You can't select the text, search for a word, ask which element was clicked, or
fix a typo without recording again, and an agent needs a vision model to read it. A `.dcast` keeps
all of that as text. When you do need pixels, `domcast export` renders MP4, WebM or GIF from the
recording.

It isn't always smaller, though. A `.dcast` grows with the page's own assets (images, fonts, CSS),
not with its length or resolution, so it depends on the page. Four recordings made with v1.0.0,
each next to the MP4 that `domcast export` renders from it (H.264, CRF 20, 30 fps, at the recorded
viewport):

| Recording | `.dcast` | MP4 |
|---|---:|---:|
| the todo app above, 12 s, 1000×640 | 37 KB | 65 KB |
| an agent's run through a docs site, 9 s, 1280×800 | 76 KB | 444 KB |
| a busy planning app, 22 s, 1280×800 | 387 KB | 966 KB |
| the same app's 3D view, video and embedded map, 35 s, 1280×800 | 1,785 KB | 2,666 KB |

The last one saves the least. It holds the page's own video file, and a WebGL canvas has no DOM to keep,
so its pixels are stored as small video tiles. A page full of large photos can come out bigger than
its MP4. `domcast opt` dedupes assets, converts PNGs to WebP where that's lossless-safe and subsets
fonts, but it can't make a page's own media small.

All four are of [our own pages](site/recordings), made by `site/recordings/make.sh`.

## Why not rrweb?

[rrweb](https://github.com/rrweb-io/rrweb) runs a script inside the page that serializes the DOM and
its changes. That's the right design for recording your own users in production. domcast records from
outside the page instead, through Chrome's DevTools protocol:

- **The engine is the source of truth.** DOM, styles and shadow roots (closed ones too) are read
  from Chrome itself, and the bytes of the images and fonts the page loaded go into the file. When a
  recording stops, domcast replays it and compares the result with the browser's final DOM
  (`self_check`), and `domcast verify --live` does the same for any URL.
- **One portable file.** No external CSS or font URLs to rot; nothing in a recording points outside it.
- **Nothing runs on replay.** The player mounts the recording in a sandboxed iframe with a strict
  CSP: no page scripts, no network.
- **It records any page you can open**, including ones you don't control, without adding anything to them.

What rrweb does that domcast doesn't: recording in every browser, and recording your users from
inside your own app.

## For agents

I expect agents to do most of the recording, inspecting and editing, and people to watch and share
what comes out. So the agent surface comes first:

- **The CLI.** Every command has `--json` (stdout is one JSON document, progress goes to stderr),
  fixed exit codes, errors with a `hint` and often `next_commands`, and no prompts.
  `start` / `mark` / `stop` record in the background for callers that can't hold a process open.
- **MCP.** `domcast mcp` serves `record_start`, `record_mark`, `record_stop`, `inspect`, `diff`,
  `annotate`, `search`, `patch` and `export` over stdio. Results are the CLI's `--json` output.
  ```json
  { "mcpServers": { "domcast": { "command": "domcast", "args": ["mcp"] } } }
  ```
- **A skill.** `domcast skill install` puts the skill into Claude Code, Codex, Cursor or Antigravity
  (`--agent` to pick one). It says what each command does, with examples, and doesn't prescribe
  workflows. It's compiled into the binary, so it matches the CLI you have.

An agent can read a recording without watching it:

```text
$ domcast inspect todo.dcast --at 9.5s
@9.50s http://127.0.0.1:8731/ (1000x640)
- main "todos A tiny local app, recorded with domcast. Add Write the format spec docs R…" [node=n19]
  - heading "todos" [node=n21]
  - paragraph "A tiny local app, recorded with domcast." [node=n24]
  - form "Add" [node=n29]
    - textbox "What needs doing?" value="" [node=n31]
    - button "Add" [node=n34]
  - list "Write the format spec docs Record a real site rec Ship the player Ask a friend …" [node=n38]
    - listitem "Write the format spec docs" [node=n112]
      - checkbox checked=true [node=n113]
…
```

The same file answers `--search "review"` (every moment that text was on the page, typed values
included), `--diff 4s..8s`, `diff a.dcast b.dcast` (element by element, across separate recordings)
and `--to-playwright`.

## Privacy and redaction

- Nothing leaves your machine: no service, no account, and the player makes no requests.
- While recording, password, credit-card and one-time-code inputs are masked by the recorder, a
  launched Chrome runs incognito, and `--trace` (console and network) strips authorization and
  cookie headers.
- `domcast patch` rewrites the file itself, at every moment of the timeline. Selector rules follow
  the page's state (an element that matches at any moment is redacted everywhere it appears, including
  copies a re-render adds later), and text rules cover every field, so the keystroke prefixes of a
  typed email go too, also where the page mirrors the typing. `--verify-no-pii` fails if anything that looks like an email, JWT, API key or
  card number is left.
- `rec --redact rules.json` applies the same rules before anything is written.
- Pixels (images, canvas tiles) can't be text-redacted. A selector rule drops them from the element.

## Format stability

The format is specified in [SCHEMA.md](SCHEMA.md) and v1 is frozen. Later versions add to it only in
ways a v1 reader survives: readers keep event codes and fields they don't know and write them back on
every rewrite, so an older `domcast` never erases a newer one's data, and a feature an old reader
couldn't safely skip sets a must-understand header bit that makes old readers refuse the file.
Decoding is bounded (size and ratio checks before any inflate, one memory cap per file), so a
malformed or hostile file fails instead of eating memory.

A recording also survives its recorder: while it runs, `rec -o out.dcast` journals to
`out.dcast.journal`, and after a kill (an agent's timeout, a crash) `domcast repair out.dcast.journal`
recovers everything up to that moment.

## Limits

- Recording is Chromium-only (Chrome, Chromium, or anything that exposes CDP). Playback is plain
  browser JavaScript; the tests replay a DOM fixture and a canvas-tile fixture in Playwright's Chromium,
  Firefox and WebKit builds.
- DRM-protected video can't be captured; the player shows a placeholder.
- Canvas and WebGL are recorded as video tiles from Chrome's compositor, but not inside cross-origin
  (out-of-process) iframes: those replay blank. The sound of MSE/`blob:` video isn't recorded.
- A replay is a document, not the app. Page scripts don't run, so you can't click into a recording
  and keep using it.
- Anything the page never loaded while recording (an image that was never scrolled into view, say)
  isn't in the file.
- Native media controls aren't shown. A video replays as its frames, with its sound and its recorded
  position, but the browser's play bar is browser chrome, not page content.

## What's in the box

The CLI is one Rust binary:

| | |
|---|---|
| [`rec`](site/src/content/docs/docs/cli/rec.md), `start` / `mark` / `stop` | record a page in a Chrome it launches, one you attach to (`--cdp`), or around a command (`-- cmd`) |
| [`repair`](site/src/content/docs/docs/cli/repair.md) | recover a killed recording from its journal |
| [`play`](site/src/content/docs/docs/cli/play.md) | open recordings in a native window on the OS webview (`--browser`: a local preview server) |
| [`inspect`](site/src/content/docs/docs/cli/inspect.md) | summary, DOM at a moment (`--at`), diff between moments, [search](site/src/content/docs/docs/cli/search.md), assets, console/network traces, a Playwright test |
| [`diff`](site/src/content/docs/docs/cli/diff.md) | what changed between two recordings or two moments, matched by element identity |
| [`annotate`](site/src/content/docs/docs/cli/annotate.md) | data-only notes, chapters and callouts on the timeline |
| [`patch`](site/src/content/docs/docs/cli/patch.md) | rewrite or redact text, nodes, attributes, inputs and traces across the whole file; `--verify-no-pii` |
| [`edit`](site/src/content/docs/docs/cli/edit.md), [`concat`](site/src/content/docs/docs/cli/concat.md) | trim, cut, speed, compress idle time, audio; join files |
| [`opt`](site/src/content/docs/docs/cli/opt.md) | dedupe assets, WebP images, subset fonts, rebalance keyframes; never makes a file bigger |
| [`export`](site/src/content/docs/docs/cli/export.md) | standalone `.html`, `.mp4`, `.webm`, `.gif`, a Markdown page of steps, or one moment frozen as static HTML (`--at`) |
| [`verify`](site/src/content/docs/docs/cli/verify.md) | check a file, replay it in headless Chrome, or compare a live page with its replay |
| [`mcp`](site/src/content/docs/docs/cli/mcp.md), `skill` | the same tools over MCP, and the agent skill |

The player, [`@domcast/player`](site/src/content/docs/docs/player.mdx), has no dependencies.
`player.min.js` is 15,970 B gzipped (the build fails above 16,384 B). Recordings with pixel tiles, synced media and audio tracks, recorded animations and transitions, a top layer (modal dialogs, popovers) or `content-visibility: auto` boxes also load
`media.min.js` (8,511 B gzipped), which should sit next to it.

```html
<script src="player.min.js"></script>
<domcast-player src="demo.dcast" controls copy-mode search></domcast-player>
```

From code: `seek`, `play`, `playUntil`, `search`, `rect`, `cursor`, `injectCSS`, `onFrame`, and events.

In JavaScript, [`@domcast/core`](site/src/content/docs/docs/core.mdx) is the CLI's own Rust code compiled to
WebAssembly (inspect, search, diff, patch, edit, concat, verify, opt), with the same output as
`domcast … --json`. [`@domcast/engine`](site/src/content/docs/docs/engine.mdx) is the recorder itself in
WebAssembly, behind any CDP connection; `@domcast/playwright` and the Chrome extension record through it.

## Examples

- [site/](site/) is the project page and the docs (Astro + Starlight). Its recordings are made by
  [site/recordings/make.sh](site/recordings/make.sh): a local app plus a few public sites, driven by
  Playwright over the CDP endpoint that `rec -- cmd` provides.
- [examples/minimal-player](examples/minimal-player/), [guided-tour](examples/guided-tour/),
  [scroll-hero](examples/scroll-hero/) and [remotion-demo](examples/remotion-demo/) are small pages
  built on the player API.

## Experimental: live streaming

Live streaming is an experiment and not part of the v1 feature set. v1 is recording and replay. The
live commands are off by default, may change or go away, and carry none of v1's stability promises.
To try them, add `--experimental` to the command or set `DOMCAST_EXPERIMENTAL=1`:

```sh
domcast live https://example.com --experimental                        # drive a headless browser from a normal tab
domcast rec https://example.com --stream -o run.dcast --experimental   # prints ws://127.0.0.1:4174/?t=<token>
domcast play --experimental 'ws://127.0.0.1:4174/?t=<token>'           # watch that stream in the browser
```

A stream is the file's own event sequence, sent over a WebSocket as it's produced, so `-o` saves a
normal `.dcast` alongside. With `--control-token`, one viewer at a time can take over the browser.

Known limits: every viewer needs the token, and browser pages may only connect from the stream's
own host or an `--allow-origin` origin. Redaction is applied as each event is sent, so it can't reach
back: a node that only starts matching later is redacted from then on, and a form value that could
still become a match is masked whole while typed. The viewer keeps everything since it joined, so
very long sessions grow its memory. Browser-drawn UI with no DOM (date and color pickers, file
choosers, the context menu, permission prompts) isn't shown to viewers yet. Details in
[STREAM.md](STREAM.md) and the [`live` page](site/src/content/docs/docs/cli/live.md).

## Docs

The docs are at [utkarshkanwat.com/domcast/docs](https://utkarshkanwat.com/domcast/docs/), next to the
[project page](https://utkarshkanwat.com/domcast/); their source is in
[site/src/content/docs](site/src/content/docs/docs/): getting started, one page per command, the
[player](site/src/content/docs/docs/player.mdx), agents and limits. The format is
[SCHEMA.md](SCHEMA.md), the design is [DESIGN.md](DESIGN.md) and [ARCHITECTURE.md](ARCHITECTURE.md),
the CLI and JS API are [CLI-AND-API.md](CLI-AND-API.md), and the experimental live streaming is
[STREAM.md](STREAM.md).

## License

MIT. domcast is a personal project by [Utkarsh Kanwat](https://utkarshkanwat.com).
