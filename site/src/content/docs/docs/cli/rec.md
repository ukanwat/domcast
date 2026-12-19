---
title: rec, start, mark, stop
description: Record.
sidebar:
  order: 1
---

Records a page into a `.dcast`. domcast reads the page through Chrome's DevTools protocol: the
DOM and CSS come from the engine, and the bytes of images and fonts the page actually loaded go
into the file. Three ways to point it at a page:

- give it a URL and it launches Chrome (headless unless `--headed`);
- `--cdp <port|url>` attaches to a browser you or a tool already run (Playwright, BrowserOS, your
  own Chrome with `--remote-debugging-port`), with `--target` to pick the tab;
- `-- <command>` runs a command while recording and stops when it exits. The command gets
  `DOMCAST_CDP_URL` (the recorded page's WebSocket URL).

`start` / `mark` / `stop` are the same recorder as a background session, so a caller that can't
hold a process open (an agent, a script) can start, do its thing, and stop. When a recording
finishes, domcast replays it against the engine's final DOM and reports the result as
`self_check`.

## Examples

```sh
domcast rec demo.dcast https://news.ycombinator.com --headed      # Ctrl+C to stop
domcast rec demo.dcast https://example.com --duration 10s --json
domcast rec demo.dcast --cdp 9222 --target "localhost:3000"
domcast rec demo.dcast http://localhost:3000 -- node drive.js    # stops when drive.js exits

domcast start https://text.npr.org --json         # {"session":"s1","pid":…,"ok":true}
domcast mark top --label "Front page"
domcast stop -o npr.dcast --json                  # {"file":…,"bytes":…,"duration_ms":…}
```

## Reference

```text
$ domcast rec --help
Record a browser session (live Chrome, existing --cdp, or wrapped command) to .dcast

Usage: domcast rec [OPTIONS] [POS]... [-- <CMD>...]

Arguments:
  [POS]...  URL and/or output .dcast path (accepts `[url]`, `[out.dcast]`, or `[out.dcast] [url]`)
  [CMD]...  Optional command to run while recording (stops automatically when command exits)

Options:
  -o, --out <OUT>                    Output .dcast path
      --cdp <CDP>                    Attach to existing Chrome/BrowserOS/Playwright CDP endpoint (port, http://, or ws://)
      --target <TARGET>              Page to record on --cdp: target id or URL/title substring (default: active/first page)
      --viewport <VIEWPORT>          Viewport size WxH (default 1280x800)
      --dpr <DPR>                    Device pixel ratio
      --color-scheme <COLOR_SCHEME>  Emulated color scheme: light or dark
      --trace                        Enable console & network trace capture (auth/cookie headers stripped)
      --rolling <ROLLING>            Retain only the last N duration (e.g. 30s)
      --audio <AUDIO>                Optional audio file to attach after recording
      --opt                          Run optimization pass automatically after stopping
      --duration <DURATION>          Maximum recording duration (e.g. 10s, 1m)
      --headed                       Show visible browser window instead of headless
      --allow-error-pages            Record Chrome's error page when the page fails to load (default: fail with exit 5)
```

```text
$ domcast start --help
Start a non-blocking background recording session (agent-native triad)

Usage: domcast start [OPTIONS] [POS]...

Arguments:
  [POS]...  Target URL and/or output hint

Options:
      --cdp <CDP>                    Attach to existing CDP endpoint
      --target <TARGET>              Page to record on --cdp: target id or URL/title substring (default: active/first page)
      --session <SESSION>            Explicit session ID (auto-assigned if omitted)
      --viewport <VIEWPORT>          Viewport size WxH
      --dpr <DPR>                    Device pixel ratio
      --color-scheme <COLOR_SCHEME>  Emulated color scheme: light or dark
      --trace                        Enable console & network trace capture
      --rolling <ROLLING>            Rolling buffer duration (e.g. 30s)
```

```text
$ domcast mark --help
Inject a named chapter/step marker into a running recording session

Usage: domcast mark [OPTIONS] <NAME>

Arguments:
  <NAME>  Marker name (slug)

Options:
      --label <LABEL>        Human-readable step label
      --selector <SELECTOR>  Optional CSS selector associated with the step
      --data <DATA>          Optional JSON metadata payload
      --session <SESSION>    Target session ID
```

```text
$ domcast stop --help
Stop a background recording session and finalize the .dcast file

Usage: domcast stop [OPTIONS]

Options:
  -o, --out <OUT>          Output .dcast path [default: recording.dcast]
      --session <SESSION>  Target session ID
      --opt                Optimize recording after finalizing
      --verify             Verify invariants (+ headless browser replay if available) after saving
```
