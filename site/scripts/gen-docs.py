#!/usr/bin/env python3
"""Writes the generated docs pages into site/src/content/docs/docs/:

- cli/<command>.md: intro + examples written here, and a "Reference" block that is the
  binary's own `--help`, so the docs can't list a flag the CLI doesn't have;
- format.md from SCHEMA.md, architecture.md from ARCHITECTURE.md (when present).

    python3 site/scripts/gen-docs.py [path/to/domcast]   # default: target/release/domcast
    python3 site/scripts/gen-docs.py --check             # exit 1 if any page is out of date
"""
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
DOCS = ROOT / "site/src/content/docs/docs"
args = [a for a in sys.argv[1:] if a != "--check"]
BIN = args[0] if args else str(ROOT / "target/release/domcast")
CHECK = "--check" in sys.argv[1:]

GLOBAL = {"--json", "--quiet", "--verbose", "--force", "--config", "--help"}


def help_text(*cmd):
    out = subprocess.run([BIN, *cmd, "--help"], capture_output=True, text=True, check=True).stdout
    # Global flags are documented once on the CLI overview page.
    keep = [l for l in out.splitlines() if not any(re.search(rf"(^|\s){g}\b", l) for g in GLOBAL)]
    return "\n".join(keep).rstrip()


def ref(*cmds):
    return "\n\n".join(f"```text\n$ domcast {' '.join(c)} --help\n{help_text(*c)}\n```" for c in cmds)


PAGES = {
    "rec": dict(
        title="rec, start, mark, stop: record",
        intro="""Records a page into a `.dcast`. domcast reads the page through Chrome's DevTools protocol: the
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
recording can be recovered with [repair](../repair/).""",
        examples="""```sh
domcast rec demo.dcast https://news.ycombinator.com --headed      # Ctrl+C to stop
domcast rec demo.dcast https://example.com --duration 10s --json
domcast rec demo.dcast --cdp 9222 --target "localhost:3000"
domcast rec demo.dcast http://localhost:3000 -- node drive.js    # stops when drive.js exits

domcast start https://text.npr.org --json         # {"ok":true,"session":"s1","pid":…,"control_port":…}
domcast mark top --label "Front page"
domcast stop -o npr.dcast --json                  # {"file":…,"bytes":…,"duration_ms":…}
```""",
        cmds=[("rec",), ("start",), ("mark",), ("stop",)],
    ),
    "play": dict(
        title="play: watch a recording",
        intro="""Opens recordings in a native window on the OS webview (WKWebView, WebView2, WebKitGTK): one
window per file, no server, no network. With no file it opens an empty window that takes
drag-and-drop and Cmd/Ctrl+O. It's what the `.dcast` file association launches (see
[viewer](../../viewer/)).

`--browser` serves one recording on a local port to your browser instead, and `--watch` reloads
it when the file (or `--wrapper`) changes. With `--wrapper page.html` the page is served with the
files in its directory, the player at `/player.min.js` and the recording at `/recording.dcast`. Builds without the `viewer` cargo feature always do
this.""",
        examples="""```sh
domcast play demo.dcast
domcast play a.dcast b.dcast --autoplay --loop
domcast play demo.dcast --start 4200 --copy          # paused at 4.2 s, text selectable
domcast play demo.dcast --browser --open
domcast play demo.dcast --browser --port 0 --watch --wrapper ./my-page.html
```""",
        cmds=[("play",)],
    ),
    "inspect": dict(
        title="inspect: read a recording without watching it",
        intro="""Prints what's in a recording as text or JSON, sized for reading by a model:

- no options: a summary (pages, clicks with selectors and accessible names, console errors,
  failed requests, markers);
- `--at <time>`: the DOM at that moment as an accessibility-style tree with node ids
  (`--selector`, `--around`, `--depth`, `--max-chars` to narrow it; `--raw-html` for HTML);
- `--diff t1..t2`: what changed between two moments;
- `--search <text>`: see [search](../search/);
- `--assets`, `--console`, `--network`: the asset table and recorded traces (`rec --trace`);
- `--to-playwright`: a Playwright test that repeats what the user did (clicks, and the values typed
  or chosen in the focused field; changes the page made itself are left out).

To compare two recordings (or two moments of one) element by element, use [diff](../diff/).""",
        examples="""```sh
domcast inspect demo.dcast
domcast inspect demo.dcast --json --fields pages,clicks,errors
domcast inspect demo.dcast --at 4.2s --selector "#modal"
domcast inspect demo.dcast --diff 6.0s..8.0s --json
domcast inspect demo.dcast --assets --json
domcast inspect demo.dcast --to-playwright -o repro.spec.ts
```

Example `--at` output (from the todo recording on the project page):

```text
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
```""",
        cmds=[("inspect",)],
    ),
    "diff": dict(
        title="diff: what changed between two recordings",
        intro="""Compares two recordings, or two moments of one, as a page: elements added, removed and changed,
text, form state, assets and stylesheets. Elements are matched by id, test id, or role plus
accessible name, never by node ids, so two separate recordings of the same app line up. Read
`identical` first, then `summary`, then `changes`. Exit `0` either way; `--json` for the full
report. `--max-changes` caps the listed DOM changes (the summary counts stay complete).""",
        examples="""```sh
domcast diff before.dcast after.dcast
domcast diff demo.dcast demo.dcast --at-a 6s --at-b 8s --json
domcast diff main.dcast branch.dcast --json | jq .summary
```""",
        cmds=[("diff",)],
    ),
    "annotate": dict(
        title="annotate: notes on the timeline",
        intro="""Adds data-only annotations (`note`, `chapter`, `callout`) to a recording's timeline. Each has a
start, an optional duration, text, and optionally a target node or selector. Players expose them
(`annotations()` in `@domcast/player/extras`, and `annotation` events) but never paint them, so
how they look is up to the page that embeds the player. `list` shows them, `rm` removes them by
id. Edits (`trim`, `cut`, `speed`) move annotations with the timeline.""",
        examples="""```sh
domcast annotate demo.dcast add --at 3.2s --dur 2s --kind callout --text "Click here" --selector "#buy" --in-place
domcast annotate demo.dcast list --json
domcast annotate demo.dcast rm a1 --in-place
```""",
        cmds=[("annotate",), ("annotate", "FILE", "add")],
    ),
    "search": dict(
        title="search: find text anywhere in the timeline",
        intro="""Text in a `.dcast` is text, so you can search every state the page was in, not just the
current frame. On the command line it's `inspect --search`; over MCP it's the `search` tool;
in the browser it's `player.search(query)` (and the search button on `<domcast-player search>`).
Each hit is a time, a node id and a snippet. Typed input values are included as they were at
each moment, so a half-typed word shows up as a separate hit.""",
        examples="""```sh
domcast inspect demo.dcast --search "Internal Server Error"
domcast inspect demo.dcast --search "review" --json
# [{"t_ms": 7401, "node_id": 31, "snippet": "Ask a friend to review"}, …]
```

```js
const hits = document.querySelector("domcast-player").player.search("review");
await player.seek(hits[0].ms);
```""",
        cmds=[],
    ),
    "patch": dict(
        title="patch: rewrite or redact the file",
        intro="""Changes the recording itself: every keyframe, mutation, input value and trace, so the change
holds at every point in the timeline and the original text is no longer in the file. Ops:
`--replace` (plain or `re:/pattern/flags`), `--set-text`, `--set-attr`, `--remove`, `--redact`,
`--blur`, `--redact-regex`; limit them in time with `--range`/`--from`/`--to`; or put them in a
JSON file with `--spec`. `--blur` redacts and also writes a blur filter into the element's inline
style, so it shows blurred in every player and export. `--dry-run` reports match counts per op. `--verify-no-pii` exits 6 if
the output still contains something that looks like an email, JWT, API key or card number, or has a
field that is redacted at only some moments. Text the same run wrote, such as the
`alex@example.com` of the first example, doesn't count.

Selector rules follow the page's state: an element that matches at any moment is redacted
everywhere it appears, including copies added later by re-renders. A redacted element keeps its
box and loses its content.

Text rules (`--redact-regex`, `--replace`) work on fields over time: if a text, attribute or form
value matches at any moment, it is rewritten at every moment, so each keystroke of a typed value
goes, also in elements that mirror the typing by replacing their text or markup. Copies of 4 or
more characters of a typed secret go wherever they are ("No results for jane.do"). Text drawn on a
canvas or in a video, and a value that was never finished, can't be matched: use `--redact` with a
selector for those.""",
        examples="""```sh
domcast patch demo.dcast -o clean.dcast --replace "me@work.com=alex@example.com" --verify-no-pii
domcast patch demo.dcast -o clean.dcast --replace "re:/sk-[A-Za-z0-9]{20,}/=sk-redacted"
domcast patch demo.dcast -o clean.dcast --remove ".cookie-banner" --set-text "h1=my list"
domcast patch demo.dcast --redact ".api-key" --dry-run --json
```

Check the result the same way you'd check any file: `domcast inspect clean.dcast --search "me@work.com"`
should find nothing.""",
        cmds=[("patch",)],
    ),
    "edit": dict(
        title="edit: change the timeline",
        intro="""Trims, cuts, speeds up, squeezes idle pauses, and adds or strips audio. Nothing is re-encoded:
it's the same events on a new clock. Everything that runs follows it: at 2x, animations, video and
attached audio play twice as fast.""",
        examples="""```sh
domcast edit demo.dcast -o short.dcast --trim 1s..10s
domcast edit demo.dcast -o short.dcast --cut 2s..3s --cut 5s..6s
domcast edit demo.dcast -o short.dcast --compress-idle 0.8s --speed 1.5x
domcast edit demo.dcast -o short.dcast --speed 8s..11s=2.5x
domcast edit demo.dcast --cut 2s..3s --dry-run --json      # {"duration_ms": …}
```""",
        cmds=[("edit",)],
    ),
    "concat": dict(
        title="concat: join recordings",
        intro="""Joins recordings into one timeline, in order. Each input keeps its own pages; the result's
`pages` list covers all of them.""",
        examples="""```sh
domcast concat part1.dcast part2.dcast -o both.dcast --json
```""",
        cmds=[("concat",)],
    ),
    "opt": dict(
        title="opt: make a file smaller",
        intro="""Deduplicates assets, converts PNG/JPEG to WebP, subsets fonts to the characters the recording
uses, and rebalances keyframes (which sets how fast random seeking is). `rec --opt` and
`stop --opt` run it for you. `--dry-run` prints the before/after numbers without writing.""",
        examples="""```sh
domcast opt raw.dcast -o small.dcast --json
domcast opt raw.dcast --in-place --webp-quality 75 --keyframe-every 5s
domcast opt raw.dcast --dry-run --json      # {"bytes_before": …, "bytes_after": …, "stats": {…}}
```""",
        cmds=[("opt",)],
    ),
    "export": dict(
        title="export: html, mp4, webm, gif, markdown",
        intro="""Turns a recording into something else, picked by the output extension (or `--to`):

- `.html`: one standalone file with the player and the recording inlined (`--wrapper page.html`
  makes your page the file, with its local scripts and stylesheets inlined too;
  `--no-controls`, `--no-search` turn those off in the default page);
- `.mp4` / `.webm` / `.gif`: rendered frame by frame in headless Chrome (`--fps`, `--size`, `--dpr`);
  `--wrapper` renders your own HTML page around the player, which must expose
  `window.__domcastRender(ms)`;
- `.md`: a Markdown page of steps, each with a cropped screenshot (`--crop-pad`).

`--at <time>` freezes one moment as a static, script-free HTML page instead of a player
(experimental: `--viewport WxH` and `--theme light|dark` lay it out for another screen).""",
        examples="""```sh
domcast export demo.dcast -o demo.html
domcast export demo.dcast --at 3.2s -o moment.html
domcast export demo.dcast -o demo.gif --fps 12 --size 800x512
domcast export demo.dcast -o demo.mp4 --fps 30 --dpr 2
domcast export demo.dcast -o guide.md
```""",
        cmds=[("export",)],
    ),
    "repair": dict(
        title="repair: recover a killed recording",
        intro="""While `rec -o out.dcast` records, it journals the events and assets to
`out.dcast.journal` (a background session keeps its journal in the sessions directory), already
redacted with the `--redact` rules. A normal stop writes the `.dcast` and deletes the journal.
If the recorder is killed (SIGKILL, an agent's timeout, a crash), `repair` turns the journal into a
`.dcast` up to the moment of the kill. The result passes `verify`, or nothing is written.
`recovered.complete` says whether the journal reached a normal end.""",
        examples="""```sh
domcast repair out.dcast.journal --json
# {"ok": true, "file": "out.dcast", "recovered": {"complete": false, "events": 412, "end_ms": 9870, …}}
domcast repair out.dcast.journal -o recovered.dcast
```""",
        cmds=[("repair",)],
    ),
    "live": dict(
        title="live (experimental): stream and drive a browser",
        # Listed in the sidebar's Experimental group instead (astro.config.mjs).
        hidden=True,
        intro=""":::caution[Experimental]
Live streaming is experimental and not part of the v1 feature set, which is recording and replay. It
may change or go away. `domcast live`, `rec --stream` and `play ws://…` refuse to start (exit 2)
unless you add `--experimental` to the command or set `DOMCAST_EXPERIMENTAL=1`.
:::

`rec --stream` sends the recording over a WebSocket as it's made: the same events as the
file, so a saved stream is a normal recording, and `-o` saves it while streaming. Every viewer
needs the token (random and printed unless `--token`), and browser pages may connect only from the
stream's own host or an `--allow-origin` origin. With `--control-token` (a second token) one viewer
at a time can take over the browser. See [streaming](../../streaming/) for what it does and its limits.

`domcast live` runs a headless browser and serves a viewer page with a URL bar, so you can drive the
browser from a normal tab. It exits when no viewer has been connected for `--idle-exit`, or after
`--deadline`. The viewer page is on the stream port + 1; behind a proxy that gives each port its
own host (a sandbox preview URL), pass the page's origin with `--allow-origin` and add
`&ws=wss://<stream host>/` to the page URL's `#t=…` fragment.""",
        examples="""```sh
domcast rec https://example.com --experimental --stream     # prints ws://127.0.0.1:4174/?t=<token>
domcast rec https://example.com --experimental --stream -o run.dcast --redact rules.json
domcast play --experimental 'ws://127.0.0.1:4174/?t=<token>' # watch it in the browser
domcast live https://example.com --experimental
DOMCAST_EXPERIMENTAL=1 domcast live https://example.com     # the same, by environment
domcast live --experimental --host 0.0.0.0 --allow-origin https://8788-<id>.preview.example   # behind a preview proxy
```""",
        cmds=[("live",)],
    ),
    "verify": dict(
        title="verify: check a recording",
        intro="""Checks a file's structure and sanitization (no scripts or event handlers survive).
`--browser` also replays it in headless Chrome and reports broken images, failed fonts, web fonts the page had and the replay lacks, console
errors and seek time, and checks that every pixel tile (canvas, WebGL, MSE video) shows its
recorded pixels while it is on screen, and that playback and seek reach the same page. A replay that
gets stuck is reported with the time it got to; verify never waits for it. `--player <player.min.js>` replays with the bundle you ship (and the
`media.min.js` next to it) instead of the built-in one. `--live <url>` records a page for `--duration` and checks that replaying the
recording gives back the page's final DOM (node count, structure, text).""",
        examples="""```sh
domcast verify demo.dcast --json
domcast verify demo.dcast --browser --json
domcast verify demo.dcast --browser --player ./public/player.min.js
domcast verify --live https://text.npr.org --duration 3s --json
```""",
        cmds=[("verify",)],
    ),
    "mcp": dict(
        title="mcp and skill: the same tools for agents",
        intro="""`domcast mcp` serves the CLI as MCP tools over stdio. Tool results are the CLI's `--json` output.
Its tools are `record_start`, `record_mark`, `record_stop`, `inspect`, `diff`, `annotate`, `search`,
`patch` and `export`. Arguments are data, never flags, and file paths stay inside the server's
working directory (or `DOMCAST_MCP_ROOT`).

`domcast skill install` writes the bundled skill (SKILL.md, what each command does, plus
references with examples) into an agent's skill folder; `domcast skill show` prints SKILL.md.
It's compiled into the binary, so it matches the CLI you run.""",
        examples="""MCP client config (Claude Code, Cursor, and others use this shape):

```json
{
  "mcpServers": {
    "domcast": { "command": "domcast", "args": ["mcp"] }
  }
}
```

```sh
claude mcp add domcast -- domcast mcp
domcast skill install                    # claude, codex, cursor, agy
domcast skill install --agent claude
domcast skill show
```""",
        cmds=[("mcp",), ("skill", "install"), ("skill", "show")],
    ),
}

OVERVIEW = """---
title: CLI overview
description: One Rust binary. Every command has --json, fixed exit codes, and no prompts.
sidebar:
  order: 0
---

`domcast` is one binary. Each command does one thing to a `.dcast` file (or records one), and they
compose however you like. Each command's page ends with its own `--help`, generated from the binary.

| Command | What it does |
|---|---|
| [`rec`, `start`, `mark`, `stop`](rec/) | record a page |
| [`repair`](repair/) | recover the recording of a killed recorder from its journal |
| [`play`](play/) | watch a recording (native window, or `--browser`) |
| [`inspect`](inspect/) | summary, DOM at a time, diff, assets, traces, Playwright test |
| [`diff`](diff/) | what changed between two recordings or two moments |
| [`annotate`](annotate/) | notes, chapters and callouts on the timeline |
| [search](search/) | find text anywhere in the timeline |
| [`patch`](patch/) | rewrite or redact the file |
| [`edit`](edit/) | trim, cut, speed, idle, audio |
| [`concat`](concat/) | join recordings |
| [`opt`](opt/) | make a file smaller |
| [`export`](export/) | html, mp4, webm, gif, markdown, or one frozen moment |
| [`verify`](verify/) | check a file, replay it, compare with a live page |
| [`mcp`, `skill`](mcp/) | for agents |

## Experimental

[`live`](live/), `rec --stream` and `play ws://…` stream a browser as it's recorded. They are
experimental, not part of the v1 feature set, and off unless you add `--experimental` to the command
or set `DOMCAST_EXPERIMENTAL=1`.

## Options every command takes

```text
      --json             Emit machine-readable JSON only to stdout
  -q, --quiet            Suppress non-error progress output on stderr
  -v, --verbose          Enable verbose diagnostic logging on stderr
  -f, --force            Allow overwriting existing output files
      --config <CONFIG>  Explicit path to domcast TOML config file
```

With `--json`, stdout is JSON only and progress goes to stderr. Exit codes: `0` ok, `2` bad
arguments, `3` file/node/selector not found, `4` output exists (use `--force`), `5` browser/CDP
error, `6` a policy check failed (`--verify-no-pii`). Errors under `--json` look like
`{"ok": false, "error": {"code", "message", "hint", "retryable"}}`.
"""


def render(order, name, p):
    title, _, desc = p["title"].partition(": ")
    hidden = "  hidden: true\n" if p.get("hidden") else ""
    front = f"---\ntitle: {title}\ndescription: {desc[:1].upper() + desc[1:]}.\nsidebar:\n  order: {order}\n{hidden}---\n"
    parts = [front + "\n" + p["intro"]]
    if p.get("todo"):
        parts.append(p["todo"])
    parts += ["## Examples", p["examples"]]
    if p["cmds"]:
        parts += ["## Reference", ref(*p["cmds"])]
    return "\n\n".join(parts) + "\n"


def format_page():
    schema = (ROOT / "SCHEMA.md").read_text()
    body = schema.split("\n", 1)[1].lstrip() if schema.startswith("# ") else schema
    return (
        "---\ntitle: The .dcast format\ndescription: The v1 container, event types and sanitizer contract.\n---\n\n"
        ":::note\nThis page is [SCHEMA.md](https://github.com/ukanwat/domcast/blob/main/SCHEMA.md), copied in by "
        "`site/scripts/gen-docs.py`.\n:::\n\n" + body
    )


def main():
    files = {f"cli/{n}.md": render(i + 1, n, p) for i, (n, p) in enumerate(PAGES.items())}
    files["cli/index.md"] = OVERVIEW
    files["format.md"] = format_page()
    stale = []
    for fname, text in files.items():
        path = DOCS / fname
        if CHECK:
            if not path.exists() or path.read_text() != text:
                stale.append(fname)
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
    if stale:
        print("out of date:", ", ".join(stale), "(run python3 site/scripts/gen-docs.py)")
        sys.exit(1)
    print("ok" if CHECK else f"wrote {len(files)} pages")


main()
