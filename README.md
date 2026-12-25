<p align="center">
  <a href="https://ukanwat.github.io/domcast/">
    <img src="docs/readme/wordmark.svg" alt="domcast" height="64">
  </a>
</p>

<p align="center">
  <b>.dcast: an open file format for recording the web.</b><br>
  A recording that is still the web page: select its text, search it, inspect it, edit it after the fact. Open spec, MIT, plays in any browser, readable by agents.
</p>

<p align="center">
  <a href="https://ukanwat.github.io/domcast/">Site</a> ·
  <a href="https://ukanwat.github.io/domcast/docs/">Docs</a> ·
  <a href="SCHEMA.md">Format spec</a> ·
  <a href="https://github.com/ukanwat/domcast/releases">Releases</a>
</p>

<a href="https://ukanwat.github.io/domcast/">
  <picture>
    <source media="(prefers-reduced-motion: reduce)" type="image/avif" srcset="docs/readme/hero-v2-still.avif">
    <source media="(prefers-reduced-motion: reduce)" srcset="docs/readme/hero-v2-still.webp">
    <source type="image/avif" srcset="docs/readme/hero-v2.avif">
    <img src="docs/readme/hero-v2.webp" width="100%" alt="A recording of a harbour planning app, playing in the domcast player. Ships move in a 3D view next to a video. The replay is paused, a search for Solveig jumps to the moment that ship was booked, and its details are selected as text.">
  </picture>
</a>

The replay is the page's own HTML and CSS, so you can select the text, search it and open it in DevTools. To try this one yourself:

```sh
# macOS and Linux: installs the right binary for your machine
curl -fsSL https://ukanwat.github.io/domcast/install.sh | sh
# or build it: cargo install --git https://github.com/ukanwat/domcast domcast

curl -LO https://ukanwat.github.io/domcast/rec/harbour.dcast
domcast play harbour.dcast --browser --open --watch
```

## What to use it for

The commands below run on real recordings. To get the rest of them:

```sh
curl -LO "https://ukanwat.github.io/domcast/rec/{release,agent-run,signup-form,docs-v3,docs-v4}.dcast"
```

### Bug reports

Attach the page to the ticket. Whoever picks it up can inspect the elements as they were when it broke. In this one, a ship got booked onto a berth that was already taken.

<img src="docs/readme/bug-report.webp" width="100%" alt="The planning app frozen at 23 seconds. Chrome's inspector is on the Solveig button, which overlaps Halcyon Reach on berth C3, and shows its classes, colour and padding.">

```sh
domcast export harbour.dcast -o bug.html --at 23s   # that moment, as a plain HTML page
domcast inspect harbour.dcast --to-playwright       # the clicks and typing, as a Playwright test
```

### Agent runs

Record the browser while an agent uses it. You get what was on the page at every step, and the agent can mark the steps as it goes.

<img src="docs/readme/agent-run.webp" width="100%" alt="An agent has just clicked Copy on a code sample. Below it are the steps it marked: open “Plan a deep arrival”, find the code, copy the snippet.">

```sh
domcast inspect agent-run.dcast                     # pages, clicks and marked steps, with times
domcast inspect agent-run.dcast --search Copied     # @7.50s [n640] Copied
domcast inspect agent-run.dcast --diff 7.4s..7.7s   # what that click changed on the page
```

### Product demos and docs

When a button gets renamed, change it in the recording. You don't have to record the demo again.

<img src="docs/readme/demo.webp" width="100%" alt="The same moment before and after the patch. The button said “Settle clashes” and now says “Fix clashes”.">

```sh
domcast patch release.dcast --in-place --replace "Settle clashes=Fix clashes"
```

`domcast edit` trims, cuts and speeds up.

### Mock a feature before you build it

Add HTML and CSS to a recording of your app, and the new part shows up in the replay. Here it's a wind forecast for the crane crew.

<img src="docs/readme/mock.webp" width="100%" alt="The planning app with a new Wind panel in the bottom right corner, outlined and labelled “added”. It shows a bar chart of the day's wind and says the cranes stop from 16:00 to 19:00.">

```sh
curl -LO "https://raw.githubusercontent.com/ukanwat/domcast/main/site/recordings/mock/wind.{html,css}"
domcast patch release.dcast -o mock.dcast \
  --insert ".insp@append=$(cat wind.html)" --add-css wind.css
```

`--insert` and `--add-css` need v1.0.1 or newer.

### Sharing without the private bits

Redaction rewrites the file, including the recorded typing.

<img src="docs/readme/redact.webp" width="100%" alt="Left: a card showing Jane Doe and jane.doe@example.com. Right: the same card after redaction, with [REDACTED] in both places.">

```sh
domcast patch signup-form.dcast -o clean.dcast \
  --redact-regex 'Jane Doe' --redact-regex '[\w.+-]+@[\w-]+\.\w+' --verify-no-pii
```

`--verify-no-pii` fails if anything that looks like an email, JWT, API key or card number is left. Password, card and one-time-code fields are already masked while recording. Text inside images and canvases can't be matched; remove those with `--redact <selector>`.

### Comparing two versions

Record a page before and after a release, and list the elements, text and styles that changed.

<img src="docs/readme/versions.webp" width="100%" alt="Version 4 of a docs page, with the differences from version 3 outlined: two reworded paragraphs, one added paragraph and new links in the sidebar.">

```sh
domcast diff docs-v3.dcast docs-v4.dcast   # add --json for scripts
```

## Record your own

```sh
domcast rec demo.dcast https://news.ycombinator.com --headed    # browse, Ctrl+C to stop
domcast rec demo.dcast http://localhost:3000 -- node drive.js   # while a script runs
domcast rec demo.dcast --cdp 9222                               # an open Chrome
```

You need Chrome or Chromium. Nothing gets injected into the page. When you stop, domcast replays the file and checks it against the browser's final DOM.

To send it to someone who doesn't have domcast:

```sh
domcast export demo.dcast -o demo.html            # one file with the player inside
domcast export demo.dcast -o demo.mp4             # or .webm, .gif (needs ffmpeg)
```

Or embed it with [the player](https://ukanwat.github.io/domcast/docs/player/) (about 16 KB gzipped). The recorded page's scripts don't run during replay and nothing is fetched over the network.

```html
<script src="player.min.js"></script>
<domcast-player src="demo.dcast" controls copy-mode search></domcast-player>
```

Download [player.min.js](https://ukanwat.github.io/domcast/assets/player.min.js), [media.min.js](https://ukanwat.github.io/domcast/assets/media.min.js) and [steps.min.js](https://ukanwat.github.io/domcast/assets/steps.min.js), and host them in one folder.

For a demo people click through, use `steps`. It stops before each recorded click and highlights the element; clicking it plays on to the next one. [How to add text to a step](https://ukanwat.github.io/domcast/docs/player/#click-through-demos).

```html
<domcast-player src="demo.dcast" steps></domcast-player>
```

## Set it up for your agent

```sh
claude mcp add domcast -- domcast mcp   # any MCP client works: the command is "domcast mcp"
domcast skill install                   # or a skill, for Claude Code, Codex, Cursor and Antigravity
```

Every command also takes `--json`, never prompts, and has fixed exit codes. [More on agents](https://ukanwat.github.io/domcast/docs/agents/).

## Live streaming (experimental)

The same recorder can stream a page while it records. The viewer gets a live copy that is itself a page, so text stays sharp and selectable, and you can take control from the other side.

<a href="https://ukanwat.github.io/domcast/#live">
  <picture>
    <source media="(prefers-reduced-motion: reduce)" type="image/avif" srcset="docs/readme/stream-still.avif">
    <source media="(prefers-reduced-motion: reduce)" srcset="docs/readme/stream-still.webp">
    <source type="image/avif" srcset="docs/readme/stream.avif">
    <img src="docs/readme/stream.webp" width="100%" alt="Simulated demo: two browser windows side by side, Source and Copy. In the source, someone drags two ships to new times on a planning board and opens a filter menu. The copy follows a moment later. It replays one recorded streaming session over a simulated network.">
  </picture>
</a>

It's behind a flag while it matures:

```sh
domcast live https://example.com --experimental      # open the printed link in another browser
domcast rec https://example.com --experimental --stream -o run.dcast
```

How it works and what's still rough: [STREAM.md](STREAM.md).

## Why not a video, or rrweb?

| | Screen video | [rrweb](https://github.com/rrweb-io/rrweb) | domcast |
|---|---|---|---|
| Select, search and copy the text | ✗ | ✓ | ✓ |
| Edit after recording: rename, redact, add UI | re-record | no built-in tool | `domcast patch` |
| Record any site without adding code to it | ✓ | ✗ needs its script in the page | ✓ records from outside, over CDP |
| Closed shadow roots, cross-origin iframes | as pixels | ✗ closed roots are out of reach; iframes need the script too | ✓ read from the engine |
| Canvas, WebGL, video | ✓ | opt-in canvas snapshots | ✓ as small video tiles |
| Fonts and images in one file | ✓ as pixels | linked by default | ✓ |
| An agent can read it | needs a vision model | raw event JSON | `inspect`, `search`, MCP |
| Replay checked against the live page | n/a | ✗ | ✓ `domcast verify` |
| Written-down file spec | ✓ | ✗ | ✓ [SCHEMA.md](SCHEMA.md), v1 |
| Records in | anything | any modern browser | Chromium; plays in any browser |

## The format

`.dcast` v1 is frozen and written down in [SCHEMA.md](SCHEMA.md): a 16-byte header, then gzipped JSON. Later versions only add to it. The spec is MIT like the code. If you write your own recorder or player, `domcast verify --browser` will check its files.

## Limits

- Canvas, WebGL and streamed video are kept as small video tiles. A canvas inside another site's iframe replays blank.
- DRM video can't be captured, and streamed (`blob:`) video loses its sound.
- A replay is a document, not the app. You can't click into it and keep using it.
- Whatever the page never loaded isn't in the file.

[All the limits](https://ukanwat.github.io/domcast/docs/limits/).

## Install

| [v1.0.3](https://github.com/ukanwat/domcast/releases/tag/v1.0.3) | |
|---|---|
| macOS | [Apple silicon](https://github.com/ukanwat/domcast/releases/download/v1.0.3/domcast-v1.0.3-macos-arm64.tar.gz) · [Intel](https://github.com/ukanwat/domcast/releases/download/v1.0.3/domcast-v1.0.3-macos-x86_64.tar.gz) |
| Linux desktop | [x86_64](https://github.com/ukanwat/domcast/releases/download/v1.0.3/domcast-v1.0.3-linux-x86_64.tar.gz) · [arm64](https://github.com/ukanwat/domcast/releases/download/v1.0.3/domcast-v1.0.3-linux-arm64.tar.gz). Needs WebKitGTK (`libwebkit2gtk-4.1-0`) |
| Linux servers, containers | [x86_64](https://github.com/ukanwat/domcast/releases/download/v1.0.3/domcast-v1.0.3-linux-x86_64-noviewer.tar.gz) · [arm64](https://github.com/ukanwat/domcast/releases/download/v1.0.3/domcast-v1.0.3-linux-arm64-noviewer.tar.gz). No WebKitGTK; `play` opens in the browser |

The Mac builds aren't signed. If you downloaded one with a browser, run `xattr -d com.apple.quarantine domcast` once. The Linux builds need glibc 2.35 or newer. Running as root, as in most containers? Chrome won't start with its sandbox there, so set `CHROME_NO_SANDBOX=1`. There's no Windows build yet.

Building from source needs Rust and a C compiler. [CONTRIBUTING.md](CONTRIBUTING.md) has slimmer builds.

## More

- [Getting started](https://ukanwat.github.io/domcast/docs/getting-started/) and [every command](https://ukanwat.github.io/domcast/docs/cli/)
- [Examples](examples/): a custom player, a guided tour, a scroll-driven hero, a Remotion video
- [`packages/`](packages/): the player, React and Playwright bindings, the Chrome extension, and the CLI's core as WebAssembly. On npm as `@domcast/player`, `core`, `engine`, `playwright`, `react` and `remotion`. The extension isn't on the Chrome Web Store yet
- [DESIGN.md](DESIGN.md) and [ARCHITECTURE.md](ARCHITECTURE.md): how it works and why

MIT. A personal project by [Utkarsh Kanwat](https://utkarshkanwat.com).
