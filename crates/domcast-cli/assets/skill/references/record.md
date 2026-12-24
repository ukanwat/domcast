# Recording: `rec`, `start` / `mark` / `stop`, `repair`, experimental live streaming

## `rec`

Records one browser tab until Ctrl+C, `--duration`, or the wrapped command exits.

```bash
domcast rec out.dcast https://example.com                   # launches headless Chrome
domcast rec out.dcast https://example.com --headed          # visible window
domcast rec out.dcast --cdp 9222                            # attach to a running browser (port, http:// or ws://)
domcast rec out.dcast --cdp 9222 --target "localhost:3000"  # pick the tab by id or URL/title substring
domcast rec out.dcast http://localhost:3000 -- node drive.mjs   # stops when drive.mjs exits
```

- The wrapped command gets `DOMCAST_CDP_URL`, the WebSocket URL of the recorded page, so a
  Playwright or Puppeteer script can `connectOverCDP` and drive that same tab.
- Useful flags: `--viewport 1280x800`, `--dpr 2`, `--color-scheme dark`, `--duration 10s`,
  `--trace` (console + network), `--opt` (run `opt` at stop), `--audio <file>`,
  `--redact rules.json` (`patch --spec` rules, applied before anything is written).
- A URL that isn't http(s) is refused unless `--allow-any-scheme`. A page that fails to load
  exits 5 unless `--allow-error-pages`.
- `--json` output includes `bytes`, `duration_ms`, `pages`, `clicks`, `self_check`
  (`ok`, `expected_nodes`, `replayed_nodes`, `structure_match`, `text_match`) and `capture`
  statistics.

## `start` / `mark` / `stop`

The same recorder as a background process, for callers that can't keep one running.

```bash
domcast start https://example.com --json
# {"ok": true, "session": "s1", "pid": 35839, "control_port": 59756}
domcast mark checkout --label "Checkout page" --selector "#pay" --json
# {"ok": true, "name": "checkout", "t_ms": 3089}
domcast stop -o run.dcast --json
# {"ok": true, "file": "…/run.dcast", "bytes": …, "duration_ms": …, "pages": …, "clicks": …, "markers": …, "assets": …}
```

`start` takes `--cdp`, `--target`, `--viewport`, `--dpr`, `--color-scheme`, `--trace` and
`--session <id>`. `mark` takes `--label`, `--selector`, `--data '<json>'`. `stop` takes `-o`
(default `recording.dcast`), `--opt`, `--verify`. Pass `--session` when more than one session
is running.

Markers are `mark` events in the file. They show up in `inspect` (`markers`) and as `marker`
events in the player.

## `repair`

A recording journals itself while it runs (`out.dcast.journal` next to the output; for
background sessions, in the sessions directory). If the recorder is killed, the journal holds
everything up to the kill:

```bash
domcast repair out.dcast.journal --json
# {"ok": true, "file": "out.dcast", "recovered": {"complete": false, "events": 412, "end_ms": 9870, …}}
```

The recovered file passes `verify`, or nothing is written. `rec` refuses to start over a leftover
journal (exit 4) unless `--force`.

## Experimental: live streaming

Not part of the v1 feature set, and it may change. Without `--experimental` (or
`DOMCAST_EXPERIMENTAL=1`) these commands exit 2 with code `EXPERIMENTAL`. No MCP tool streams.

```bash
domcast rec https://example.com --experimental --stream  # ws://127.0.0.1:4174/?t=<token>, printed on stderr
domcast rec https://example.com --experimental --stream -o run.dcast   # stream and save the same recording
domcast rec https://example.com --experimental --stream 0.0.0.0:4174 --token T --allow-origin https://viewer.example
domcast play --experimental 'ws://127.0.0.1:4174/?t=<token>'           # watch it in the browser
domcast live https://example.com --experimental          # headless browser + a viewer page with a URL bar
```

- A stream is the same event sequence as the file, sent as it's made. Streaming never changes
  the saved file.
- Every viewer needs the token. Browser pages may connect only from the stream's own host or an
  `--allow-origin` origin.
- `--control-token C` (different from the viewer token) lets one viewer at a time take over:
  pointer, keys, wheel, text, navigation and viewport go through Chrome's input domains.
- `--redact rules.json` applies to the stream as each event is sent. It can't reach back to
  events already sent, so form values that could still become a match are masked whole while
  typed; the saved file gets the full redaction at stop.
- `domcast live` takes `--port` (default 8787; the viewer page is on the next port), `--host`,
  `--idle-exit` and `--deadline`.

## Examples

```bash
# Record a local app for 10 s at a phone viewport, dark mode, with console and network
domcast rec app.dcast http://localhost:5173 --viewport 390x844 --color-scheme dark --trace --duration 10s --json

# Record whatever a Playwright script does in an already-running Chrome
domcast rec run.dcast --cdp 9222 -- node script.mjs

# Record a signed-in tab of your own browser (started with --remote-debugging-port=9222)
domcast rec inbox.dcast --cdp 9222 --target "mail."
```

In JS, `@domcast/playwright`'s `attachDomcast(page, { trace })` records a Playwright page with
the same engine (`mark(name)`, `stop()`, `save(path)`).
