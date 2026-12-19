---
name: domcast
description: Record, sanitize, inspect, edit, and export self-contained .dcast web UI recordings using the domcast CLI and headless @domcast/player API. Use when recording interactive product demos, creating launch videos or scroll-driven heroes, generating docs/SOP guides, debugging UI bugs from a .dcast file, or capturing verifiable UI proof while driving a browser.
---

# domcast

`domcast` produces open, self-contained, script-free `.dcast` web recordings (DOM, Shadow DOM, `adoptedStyleSheets`, CSS, subsetted fonts, WebP images, canvas snapshots, optional Opus audio) with a native Rust CLI, a ≤16 KB zero-dep headless player (`@domcast/player`), and a 1-line Web Component (`<domcast-player>`).

## Quick Decision Tree

Which workflow do you need?

- **Record an interactive product demo, sanitize PII, or build a custom guided tour** → read [references/interactive-demos.md](references/interactive-demos.md)
- **Compose an animated launch video, zoom/cursor choreography, Remotion scene, or 60fps MP4** → read [references/animated-videos.md](references/animated-videos.md)
- **Embed offline HTML demos, copyable/searchable docs, scroll-driven heroes, or Markdown SOPs** → read [references/docs-and-guides.md](references/docs-and-guides.md)
- **Debug a UI bug from a `.dcast` recording or capture verifiable UI proof of your browser changes** → read [references/agent-debugging.md](references/agent-debugging.md)

## Safety & Token-Budget Rules (Always Follow)

1. **Always pass `--json` when scripting or reading output programmatically.** `stdout` emits pure data only; progress, warnings, and truncation notices go to `stderr`. You can also set `DOMCAST_FORMAT=json`.
2. **Respect the 3-level `inspect` drill-down to protect token budgets:**
   - Start with Level 1: `domcast inspect file.dcast --json` (~400 tokens: pages, clicks, errors, failed requests, markers).
   - Drill to Level 2: `domcast inspect file.dcast --at 4.2s --selector "#modal" --depth 6 --max-chars 8000` (~600–1500 tokens).
   - Drill to Level 3: `domcast inspect file.dcast --diff 3.9s..4.3s --json` for exact semantic DOM, style, and network deltas.
   - **Never** pass `--raw-html` unless you have already narrowed to a small `--selector` or `--around n<id>`. Always check `stderr` for truncation notices.
3. **Always run PII verification before publishing or sharing:**
   - Run `domcast patch raw.dcast -o clean.dcast --spec patches.json --verify-no-pii` (or inline `--replace`/`--redact`/`--remove`).
   - Exit code `6` means residual email, JWT, API key, or card patterns were detected — fix the patch rules and re-run until exit code `0`.
   - Selector rules (`--redact`, `--remove`, `--set-*`) apply to the page state at every moment, including elements added later by the app; `--replace 'preset:pii=[REDACTED]'` scrubs every email/JWT/API key/card number, including in traces and annotations.
   - Use `--dry-run --json` to preview mutating transforms safely. Commands never prompt on non-TTY stdin and refuse to overwrite existing outputs without `--force` or `--in-place`.
4. **Use non-blocking sessions when driving a live browser (BrowserOS / Playwright / CDP):**
   - Prefer `start` → drive browser + `mark` → `stop` over juggling background subshells, `SIGINT`, or timing races.
5. **Follow self-correcting errors:** When a command exits non-zero with `--json`, read `error.code`, `error.hint`, and `error.next_commands` to recover deterministically.

## Non-Blocking Session Pattern

```bash
# 1. Start recording in the background (returns session handle immediately)
domcast start proof.dcast --cdp 9222 --trace --json
# -> { "session": "s1", "pid": 48210, "out": "proof.dcast" }

# 2. Drive the browser normally (Playwright, BrowserOS, CDP) and drop step markers
domcast mark "create-project" --label "Create a new workspace" --selector "#new-btn"

# 3. Stop cleanly, flush final keyframe, optimize, and inspect summary stats
domcast stop --session s1 --json
# -> { "file": "proof.dcast", "bytes": 148220, "duration_ms": 14200, "pages": 3, "clicks": 6 }
```

## CLI Cheatsheet

Config precedence: CLI flags > `DOMCAST_*` env vars > `~/.config/domcast/config.toml` > defaults.

### Capture
```bash
# Launch Chrome and record (Ctrl+C stops & optimizes)
domcast rec demo.dcast https://myapp.com --viewport 1280x800 [--trace] [--audio voice.ogg] [--duration 30s] [--headed]

# Attach to existing Chrome / BrowserOS / Playwright CDP endpoint
domcast rec demo.dcast --cdp 9222
domcast rec demo.dcast --cdp ws://...

# Wrap a script/test (sets DOMCAST_CDP_URL, auto-stops on exit)
domcast rec demo.dcast -- node scripts/demo-flow.mjs

# Non-blocking session commands
domcast start demo.dcast --cdp 9222 [--trace] [--json]
domcast mark "step-name" --label "Human label" [--selector "#el"]
domcast stop [--session s1] [--json]

# Killed mid-recording (timeout, SIGKILL)? The journal next to the output recovers it
domcast repair demo.dcast.journal [--json]
```

### Transform (Immutable by default; use `-o`, `--in-place`, `--dry-run`, `--force`)
```bash
# Optimize: SHA-256 dedup, WebP transcode, unused CSS/font pruning, font subsetting
domcast opt raw.dcast -o demo.dcast [--webp-quality 82] [--keyframe-every 5s] [--no-fonts]

# Rewrite/redact DOM, inputs, and traces permanently
domcast patch raw.dcast -o clean.dcast \
  --replace "real@corp.com=alex@acme.dev" \
  --replace "re:/sk-[A-Za-z0-9]{20,}/=sk-demo-redacted" \
  --redact ".api-key,[data-pii]" \
  --remove ".intercom-launcher,.cookie-banner" \
  --set-attr ".pricing-card@data-featured=true" \
  [--from 2.0s --to 6.5s] \
  [--spec patches.json] \
  [--verify-no-pii]

# Non-destructive timeline surgery (zero pixel re-encode)
domcast edit demo.dcast -o tight.dcast \
  --trim 0.8s..16.0s \
  --cut 4.0s..6.2s \
  --compress-idle 1.5s \
  --speed 1.25x \
  --speed 8.0s..11.0s=2.5x

# Stitch multiple recordings
domcast concat part1.dcast part2.dcast -o full.dcast
```

### Inspect
```bash
domcast inspect bug.dcast [--json] [--fields meta,clicks,errors]
domcast inspect bug.dcast --at 4.2s [--selector "#modal"] [--around n42] [--depth 6] [--max-chars 8000] [--boxes] [--styles] [--raw-html]
domcast inspect bug.dcast --diff 3.9s..4.3s [--json]
domcast inspect bug.dcast --search "Internal Server Error" [--json]
domcast inspect bug.dcast --assets [--json]
domcast inspect bug.dcast --to-playwright [-o repro.spec.ts]

# Semantic diff of TWO recordings (or two moments): added/removed/changed elements, text, assets, styles
domcast diff before.dcast after.dcast [--at-a 3s --at-b 4s] --json   # read `identical`, `summary`, `changes[]`

# Data-only annotations (note | chapter | callout); never rendered by the player
domcast annotate demo.dcast add --at 3.2s --kind callout --text "Click Save" --selector "#save" --in-place
domcast annotate demo.dcast list --json
domcast annotate demo.dcast rm a1 --in-place
```

### Export, Preview & Skill
```bash
domcast export demo.dcast -o demo.html [--wrapper ./my-wrapper.html] [--title "Demo"] [--autoplay] [--loop]
domcast export demo.dcast -o launch.mp4 [--fps 60] [--dpr 2] [--wrapper ./my-scene.html]
domcast export demo.dcast -o guide.md [--crop-pad 48]
# Freeze one moment as a static, offline, script-free page (selectable text, opens anywhere)
domcast export demo.dcast --at 3.2s -o page.html --json
# EXPERIMENTAL (html only): another viewport / theme; scroll and cursor positions are approximate
domcast export demo.dcast --at 3.2s -o mobile.html --viewport 390x844 --theme dark
# Explicit target override: --to html|mp4|webm|gif|guide

domcast play demo.dcast                     # native window (OS webview)
domcast play demo.dcast --browser [--wrapper ./my-scene.html] [--port 4173] [--watch]

domcast skill install [--agent claude|codex|cursor|agy|all] [--dir <path>]
domcast skill show
```

## Semantic Exit Codes

| Code | Meaning | Agent action |
|---:|---|---|
| `0` | Success | Proceed |
| `2` | Invalid arguments, CSS selector, or timestamp range | Fix CLI flags and retry |
| `3` | Input file, node ID, or selector match not found | Query `domcast inspect <file> --json` or `--at <t> --boxes` |
| `4` | Output file already exists without `--force` | Pass `--force`, choose a new `-o` path, or use `--in-place` |
| `5` | Browser / CDP connection failed or timed out | Verify Chrome/CDP port and retry |
| `6` | Policy gate failed (e.g. `--verify-no-pii` found residual secrets) | Add redaction/replace rules and re-run `patch --verify-no-pii` |

## Core Reference Docs

- [references/interactive-demos.md](references/interactive-demos.md) — Multi-page capture, `patch --spec`, custom guided walkthroughs (`rect().screen` + `playUntil()`)
- [references/animated-videos.md](references/animated-videos.md) — Launch videos, `injectCSS()` + `onFrame()`, Remotion `<Domcast>`, `window.__domcastRender`, 60fps MP4
- [references/docs-and-guides.md](references/docs-and-guides.md) — Standalone `.html` bundles, `<domcast-player>`, scroll-driven heroes, `guide.md` SOPs
- [references/agent-debugging.md](references/agent-debugging.md) — UI bug triage (`inspect` → `--at --boxes` → `--diff` → `--to-playwright`) and UI proof recordings
