<p align="center">
  <a href="https://utkarshkanwat.com/domcast/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/readme/wordmark-dark.svg">
      <img src="docs/readme/wordmark-light.svg" alt="domcast" height="60">
    </picture>
  </a>
</p>

<p align="center">
  <b>An open format for recording the web.</b><br>
  A <code>.dcast</code> file keeps the page itself, not a video of it.
</p>

<p align="center">
  <a href="https://utkarshkanwat.com/domcast/">Site</a> ·
  <a href="https://utkarshkanwat.com/domcast/docs/">Docs</a> ·
  <a href="SCHEMA.md">Format spec</a> ·
  <a href="https://github.com/ukanwat/domcast/releases">Releases</a>
</p>

<a href="https://utkarshkanwat.com/domcast/">
  <picture>
    <source media="(prefers-reduced-motion: reduce)" srcset="docs/readme/hero-still.webp">
    <img src="docs/readme/hero.webp" width="100%" alt="A recording of a harbour planning app plays in the domcast player. It's paused and the ship's details are selected as text. A search for “moved to T2” jumps to the moment that message appeared. Then domcast patch renames the “Settle clashes” button to “Fix clashes” in the recording.">
  </picture>
</a>

That's an animated image, so you can't select anything in it. In the recording you can:

```sh
# the binary, for Apple silicon (other builds are under Install)
curl -L https://github.com/ukanwat/domcast/releases/download/v1.0.0/domcast-v1.0.0-macos-arm64.tar.gz | tar xz
sudo mv domcast-v1.0.0-macos-arm64/domcast /usr/local/bin/
# or build it: cargo install --git https://github.com/ukanwat/domcast domcast-cli

# the recording above
curl -LO https://utkarshkanwat.com/domcast/rec/release.dcast
domcast play release.dcast --browser --open --watch

# the same tools for your agent
claude mcp add domcast -- domcast mcp
```

## Read it

This is 4.5 seconds in, as you see it and as `inspect` prints it. An agent can answer questions about a recording from this, without a vision model.

<img src="docs/readme/moment.webp" width="100%" alt="The app 4.5 seconds into the recording: the berth timeline, and the details of the ship Aldis">

```text
$ domcast inspect release.dcast --at 4.5s --selector "section aside"
…
    - heading "Aldis" [node=n1764]
…
  - text "Berth" [node=n1778]
  - text "T2, Timber Wharf" [node=n1780]
  - text "From" [node=n1783]
  - text "Saltmouth" [node=n1785]
  - text "Next port" [node=n1788]
  - text "Orrness" [node=n1790]
…
```

```sh
domcast inspect release.dcast                       # pages, clicks and marks, with times
domcast inspect release.dcast --search "moved to"   # @3.60s [n1846] Aldis moved to T2 at 13:30
domcast inspect release.dcast --diff 5s..7s         # what changed on the page in between
domcast inspect release.dcast --to-playwright       # the clicks and typing, as a Playwright test
```

## Change it

The button got renamed after you recorded the demo? Rename it in the recording. With `play --watch` still running, the replay reloads.

```sh
domcast patch release.dcast --in-place --replace "Settle clashes=Fix clashes"
```

Redaction works the same way. Here someone typed their details into a form, and the page copied them onto a card. Both are gone from every frame, down to the half-typed keystrokes:

<img src="docs/readme/redact.webp" width="100%" alt="Left: a sign-up form and a card, both showing Jane Doe and jane.doe@example.com. Right: the same moment after redaction, with [REDACTED] in all four places.">

```sh
curl -LO https://utkarshkanwat.com/domcast/rec/signup-form.dcast
domcast patch signup-form.dcast -o clean.dcast \
  --redact-regex 'Jane Doe' --redact-regex '[\w.+-]+@[\w-]+\.\w+' --verify-no-pii
```

`--verify-no-pii` fails if anything that looks like an email, JWT, API key or card number is left. Password, card and one-time-code fields are already masked while recording. Text inside images and canvases can't be matched; remove those with `--redact <selector>`.

`edit` trims, cuts and speeds up. `diff` compares two recordings element by element.

## Record your own

```sh
domcast rec demo.dcast https://news.ycombinator.com --headed    # browse, Ctrl+C to stop
domcast rec demo.dcast http://localhost:3000 -- node drive.js   # while a script drives the page
domcast rec demo.dcast --cdp 9222                               # a Chrome with that debugging port
```

It needs Chrome or Chromium, and nothing added to the page. When it stops, it replays the result and checks it against the browser's final DOM.

Then send it to someone who has never heard of domcast:

```sh
domcast export demo.dcast -o demo.html            # one file with the player inside
domcast export demo.dcast -o demo.mp4             # or .webm, .gif (needs ffmpeg)
domcast export demo.dcast -o page.html --at 4.5s  # one moment, as a static page
```

Or put it on your own page with [the player](https://utkarshkanwat.com/domcast/docs/player/): about 16 KB gzipped, no dependencies. Page scripts never run in a replay, and it makes no network requests.

```html
<script src="player.min.js"></script>
<domcast-player src="demo.dcast" controls copy-mode search></domcast-player>
```

## Give it to your agent

```json
{ "mcpServers": { "domcast": { "command": "domcast", "args": ["mcp"] } } }
```

Or `domcast skill install`, which adds a skill to Claude Code, Codex, Cursor and Antigravity.

The agent can record its own browser, mark each step, and search, diff, patch or export what came out. Every CLI command also takes `--json`, never prompts, and has fixed exit codes. [More on agents](https://utkarshkanwat.com/domcast/docs/agents/).

## Why not a video, or rrweb?

| | Video | [rrweb](https://github.com/rrweb-io/rrweb) | domcast |
|---|---|---|---|
| What it keeps | pixels | the DOM and its changes | the DOM and its changes |
| How it records | the screen | a script inside your page | from outside, over Chrome's DevTools protocol |
| Images and fonts | in the pixels | linked by default | in the file |
| Records in | anything | any modern browser | Chromium only |
| Best at | playing anywhere | recording your users in production | recordings you want to read, edit or hand on |

A `.dcast` isn't always smaller than a video. It grows with the page's own images, fonts and CSS, not with length or resolution. These are four recordings of our own pages, next to the MP4 that `domcast export` makes from each (H.264, CRF 20, 30 fps):

| Recording | `.dcast` | MP4 |
|---|---:|---:|
| [a small todo app](site/public/rec/todo.dcast), 12 s | 37 KB | 65 KB |
| [an agent reading docs](site/public/rec/agent-run.dcast), 9 s | 76 KB | 444 KB |
| [the planning app above](site/public/rec/release.dcast), 22 s | 387 KB | 966 KB |
| [its 3D view, video and map](site/public/rec/harbour.dcast), 35 s | 1,785 KB | 2,666 KB |

A page full of large photos can come out bigger than its MP4.

## The format

`.dcast` v1 is frozen and written down in [SCHEMA.md](SCHEMA.md): a 16-byte header, then gzipped JSON. Later versions only add to it. The spec is MIT like the code, so write your own recorder or player; `domcast verify --browser` will check its files.

## Limits

- Canvas, WebGL and streamed video are kept as small video tiles. A canvas inside another site's iframe replays blank.
- DRM video can't be captured, and streamed (`blob:`) video loses its sound.
- A replay is a document, not the app. You can't click into it and keep using it.
- Whatever the page never loaded isn't in the file.

[All the limits](https://utkarshkanwat.com/domcast/docs/limits/).

## Install

| [v1.0.0](https://github.com/ukanwat/domcast/releases/tag/v1.0.0) | |
|---|---|
| macOS | [Apple silicon](https://github.com/ukanwat/domcast/releases/download/v1.0.0/domcast-v1.0.0-macos-arm64.tar.gz) · [Intel](https://github.com/ukanwat/domcast/releases/download/v1.0.0/domcast-v1.0.0-macos-x86_64.tar.gz) |
| Linux desktop | [x86_64](https://github.com/ukanwat/domcast/releases/download/v1.0.0/domcast-v1.0.0-linux-x86_64.tar.gz) · [arm64](https://github.com/ukanwat/domcast/releases/download/v1.0.0/domcast-v1.0.0-linux-arm64.tar.gz). Needs WebKitGTK (`libwebkit2gtk-4.1-0`) |
| Linux servers, containers | [x86_64](https://github.com/ukanwat/domcast/releases/download/v1.0.0/domcast-v1.0.0-linux-x86_64-noviewer.tar.gz) · [arm64](https://github.com/ukanwat/domcast/releases/download/v1.0.0/domcast-v1.0.0-linux-arm64-noviewer.tar.gz). No WebKitGTK; `play` opens in the browser |

The Mac builds aren't signed. If you downloaded one with a browser, run `xattr -d com.apple.quarantine domcast` once. The Linux builds need glibc 2.35 or newer. There's no Windows build yet.

Building from source needs Rust and a C compiler. [CONTRIBUTING.md](CONTRIBUTING.md) has slimmer builds.

## More

- [Getting started](https://utkarshkanwat.com/domcast/docs/getting-started/) and [every command](https://utkarshkanwat.com/domcast/docs/cli/)
- [Examples](examples/): a custom player, a guided tour, a scroll-driven hero, a Remotion video
- [`packages/`](packages/): the player, React and Playwright bindings, the Chrome extension, and the CLI's core as WebAssembly. They aren't on npm or the Chrome Web Store yet
- [DESIGN.md](DESIGN.md) and [ARCHITECTURE.md](ARCHITECTURE.md): how it works and why
- Live streaming a page is experimental and off by default: [STREAM.md](STREAM.md)

MIT. A personal project by [Utkarsh Kanwat](https://utkarshkanwat.com).
