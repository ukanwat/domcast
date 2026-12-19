#!/usr/bin/env python3
"""Writes docs/<primitive>.md. The "Reference" block on each page is the binary's own
`--help`, so the docs can't list a flag the CLI doesn't have.

    python3 docs/gen.py [path/to/domcast]      # default: target/release/domcast
    python3 docs/gen.py --check                # exit 1 if any page is out of date
"""
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
DOCS = ROOT / "docs"
args = [a for a in sys.argv[1:] if a != "--check"]
BIN = args[0] if args else str(ROOT / "target/release/domcast")
CHECK = "--check" in sys.argv[1:]

GLOBAL = {"--json", "--quiet", "--verbose", "--force", "--config", "--help"}


def help_text(*cmd):
    out = subprocess.run([BIN, *cmd, "--help"], capture_output=True, text=True, check=True).stdout
    # Global flags are documented once in docs/README.md.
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
`self_check`.""",
        examples="""```sh
domcast rec demo.dcast https://news.ycombinator.com --headed      # Ctrl+C to stop
domcast rec demo.dcast https://example.com --duration 10s --json
domcast rec demo.dcast --cdp 9222 --target "localhost:3000"
domcast rec demo.dcast http://localhost:3000 -- node drive.js    # stops when drive.js exits

domcast start https://text.npr.org --json         # {"session":"s1","pid":…,"ok":true}
domcast mark top --label "Front page"
domcast stop -o npr.dcast --json                  # {"file":…,"bytes":…,"duration_ms":…}
```""",
        cmds=[("rec",), ("start",), ("mark",), ("stop",)],
    ),
    "play": dict(
        title="play: preview locally",
        intro="""Serves a recording on a local port with the player, for looking at it in a browser.
`--watch` reloads when the file (or `--wrapper`) changes.""",
        examples="""```sh
domcast play demo.dcast --open
domcast play demo.dcast --port 0 --watch --wrapper ./my-page.html
```""",
        todo="<!-- TODO(merge): the native viewer (`domcast play` from the w2-viewer branch) may replace this page's behaviour; re-run docs/gen.py after merging. -->",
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
- `--search <text>`: see [search](search.md);
- `--assets`, `--console`, `--network`: the asset table and recorded traces (`rec --trace`);
- `--to-playwright`: a Playwright test that repeats the recorded interactions.""",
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
@7.00s http://127.0.0.1:8731/ (1000x640)
- main "todos A tiny local app, recorded with domcast. …" [node=n24]
  - heading "todos" [node=n26]
  - form "Add" [node=n2]
    - textbox "What needs doing?" value="" [node=n3]
    - button "Add" [node=n40]
  - list "…" [node=n44]
    - listitem "Ship the player" [node=n121]
      - checkbox checked=false [node=n122]
```""",
        cmds=[("inspect",)],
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
# [{"t_ms": 5698, "node_id": 3, "snippet": "Ask a friend to review"}, …]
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
JSON file with `--spec`. `--dry-run` reports match counts per op. `--verify-no-pii` exits 6 if
the output still contains something that looks like an email, JWT, API key or card number.""",
        todo="<!-- TODO(patch): `--redact <selector>` currently misses nodes added by later mutations (re-rendered lists). Check with `inspect --search` after redacting until that's fixed. -->",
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
it's the same events on a new clock.""",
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
    "export": dict(
        title="export: html, mp4, webm, gif, markdown",
        intro="""Turns a recording into something else, picked by the output extension (or `--to`):

- `.html`: one standalone file with the player and the recording inlined;
- `.mp4` / `.webm` / `.gif`: rendered frame by frame in headless Chrome (`--fps`, `--size`, `--dpr`);
  `--wrapper` renders your own HTML page around the player, which must expose
  `window.__domcastRender(ms)`;
- `.md`: a Markdown page of steps, each with a cropped screenshot (`--crop-pad`).""",
        todo="<!-- TODO(merge): `export --at <time>` (single frame) lands from another branch; re-run docs/gen.py after merging. -->",
        examples="""```sh
domcast export demo.dcast -o demo.html
domcast export demo.dcast -o demo.gif --fps 12 --size 800x512
domcast export demo.dcast -o demo.mp4 --fps 30 --dpr 2
domcast export demo.dcast -o guide.md
```""",
        cmds=[("export",)],
    ),
    "verify": dict(
        title="verify: check a recording",
        intro="""Checks a file's structure and sanitization (no scripts or event handlers survive).
`--browser` also replays it in headless Chrome and reports broken images, failed fonts, console
errors and seek time. `--live <url>` records a page for `--duration` and checks that replaying the
recording gives back the page's final DOM (node count, structure, text).""",
        examples="""```sh
domcast verify demo.dcast --json
domcast verify demo.dcast --browser --json
domcast verify --live https://text.npr.org --duration 3s --json
```""",
        cmds=[("verify",)],
    ),
    "mcp": dict(
        title="mcp and skill: the same tools for agents",
        intro="""`domcast mcp` serves the CLI as MCP tools over stdio. Tool results are the CLI's `--json` output.
Tools: `record_start`, `record_mark`, `record_stop`, `inspect`, `search`, `patch`, `export`.

`domcast skill install` writes the bundled SKILL.md (a cheatsheet of commands, flags and exit codes)
into an agent's skill folder; `domcast skill show` prints it.""",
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

PLAYER = """# player: `<domcast-player>` and the headless API

`@domcast/player` plays `.dcast` files in any modern browser. It has no dependencies and the
standalone bundle (`player.min.js`) is under 15 KB gzipped. The recording is mounted in a sandboxed
iframe with a strict CSP: no scripts from the recording run, and it can't make network requests.

## Element

```html
<script src="player.min.js"></script>
<domcast-player src="demo.dcast" controls copy-mode search autoplay loop></domcast-player>
```

Attributes: `src`, `controls`, `copy-mode`, `search`, `fit` (`contain` | `cover` | `none`),
`autoplay`, `loop`, `rate`. The element fires `load` (detail: `meta()`) and exposes the API below as
`element.player`.

## API

```ts
import { createPlayer } from "@domcast/player";

const player = await createPlayer(el, { src: "demo.dcast", fit: "contain", copyMode: true });
await player.seek(4200);
await player.playUntil(8500);
player.play(); player.pause(); player.setRate(1.5);

player.search("review");          // [{ ms, nodeId, snippet, rect }]
player.rect("#create-btn");       // { x, y, w, h, visible, screen } | null
player.cursor();                  // { x, y, screen, down, clicking, targetId?, selector? }
const undo = player.injectCSS(".card { outline: 2px solid red }");
const off = player.onFrame((ms, ctx) => { /* ctx: { ms, doc, byId, query, rect, cursor } */ });
player.on("click", (e) => {});    // also: navigate, marker, console, network, state, time
player.meta();                    // { durationMs, viewport, pages, clicks, markers, hasAudio, … }
player.setCopyMode(true);
player.destroy();
```

The full types are in [packages/player/src/types.ts](../packages/player/src/types.ts).

<!-- TODO(merge): @domcast/core (w25-core) and live streams (w25-stream) add a stream source; document here after merging. -->
"""

INDEX = """# domcast docs

One page per primitive. Each page's reference block is the CLI's own `--help`
(regenerate with `python3 docs/gen.py`).

| | |
|---|---|
| [rec, start, mark, stop](rec.md) | record a page |
| [play](play.md) | preview locally |
| [inspect](inspect.md) | summary, DOM at a time, diff, assets, traces, Playwright test |
| [search](search.md) | find text anywhere in the timeline |
| [patch](patch.md) | rewrite or redact the file |
| [edit](edit.md) | trim, cut, speed, idle, audio |
| [concat](concat.md) | join recordings |
| [export](export.md) | html, mp4, webm, gif, markdown |
| [verify](verify.md) | check a file, replay it, compare with a live page |
| [mcp and skill](mcp.md) | for agents |
| [player](player.md) | `<domcast-player>` and the JS API |

The file format is in [SCHEMA.md](../SCHEMA.md), the design in [DESIGN.md](../DESIGN.md).

<!-- TODO(merge): live streaming (`domcast live`, `rec --stream`; see STREAM.md) is built on the same event
format and lands from the w25-stream branch. Add a page here after merging. -->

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


def render(name, p):
    parts = [f"# {p['title']}", p["intro"]]
    if p.get("todo"):
        parts.append(p["todo"])
    parts += ["## Examples", p["examples"]]
    if p["cmds"]:
        parts += ["## Reference", ref(*p["cmds"])]
    return "\n\n".join(parts) + "\n"


def main():
    files = {f"{n}.md": render(n, p) for n, p in PAGES.items()}
    files["player.md"] = PLAYER
    files["README.md"] = INDEX
    stale = []
    for fname, text in files.items():
        path = DOCS / fname
        if CHECK:
            if not path.exists() or path.read_text() != text:
                stale.append(fname)
        else:
            path.write_text(text)
    if stale:
        print("out of date:", ", ".join(stale), "(run python3 docs/gen.py)")
        sys.exit(1)
    print("ok" if CHECK else f"wrote {len(files)} pages")


main()
