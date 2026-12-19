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
`self_check`. A recording that isn't what the page showed is saved, but `rec` and `stop` exit 6
(`CAPTURE_NOT_FAITHFUL`) and say why. While it records, `rec -o` keeps a journal next to the output, so a killed
recording can be recovered with [repair](../repair/).

## Examples

```sh
domcast rec demo.dcast https://news.ycombinator.com --headed      # Ctrl+C to stop
domcast rec demo.dcast https://example.com --duration 10s --json
domcast rec demo.dcast --cdp 9222 --target "localhost:3000"
domcast rec demo.dcast http://localhost:3000 -- node drive.js    # stops when drive.js exits

domcast start https://text.npr.org --json         # {"ok":true,"session":"s1","pid":…,"control_port":…}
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
  -o, --out <OUT>                      Output .dcast path
      --cdp <CDP>                      Attach to existing Chrome/BrowserOS/Playwright CDP endpoint (port, http://, or ws://)
      --target <TARGET>                Page to record on --cdp: target id or URL/title substring (default: active/first page)
      --viewport <VIEWPORT>            Viewport size WxH (default 1280x800)
      --dpr <DPR>                      Device pixel ratio
      --color-scheme <COLOR_SCHEME>    Emulated color scheme: light or dark
      --trace                          Enable console & network trace capture (auth/cookie headers stripped)
      --audio <AUDIO>                  Optional audio file to attach after recording
      --opt                            Run optimization pass automatically after stopping
      --duration <DURATION>            Maximum recording duration (e.g. 10s, 1m)
      --headed                         Show visible browser window instead of headless
      --stream [<ADDR>]                [experimental: needs --experimental] Stream live over WebSocket ([addr:]port; default 127.0.0.1:4174, or 0.0.0.0:4174 with --token). Without -o no file is written; with -o the same recording is also saved (streaming never changes what is recorded)
      --experimental                   Turn on live streaming, which is experimental and not part of the v1 feature set (or set DOMCAST_EXPERIMENTAL=1)
      --token <TOKEN>                  Viewer token for --stream (default: a random one, printed in the viewer URL). Every viewer needs it
      --control-token <CONTROL_TOKEN>  Token for the control scope of --stream (takeover), different from the viewer token; without it takeover is off
      --allow-origin <ORIGIN>          A browser origin (scheme://host[:port]) whose pages may connect to --stream, besides pages on the stream's own host (repeatable)
      --redact <RULES_JSON>            Redaction rules (patches.json, same format as `patch --spec`) applied before frames leave the machine and to the file
      --allow-error-pages              Record Chrome's error page when the page fails to load (default: fail with exit 5)
      --no-platform-fonts              Don't pack the platform (system) fonts the page's text used: replays then lay text out with the viewer's own fonts for names like Verdana or system-ui (SCHEMA.md §3.3)
      --allow-any-scheme               Allow a page URL that is not http(s) (file://, data:, chrome://, ...): its content (e.g. a local file) goes into a shareable recording, so it is refused by default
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
      --allow-any-scheme             Allow a page URL that is not http(s) (file://, data:, chrome://, ...): its content (e.g. a local file) goes into a shareable recording, so it is refused by default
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
