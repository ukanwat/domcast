---
name: domcast
description: The domcast CLI and .dcast files, an open format for recording web pages as DOM, CSS and loaded assets instead of pixels. Use when a task involves a .dcast file, or recording, reading, searching, comparing, redacting, editing, exporting or verifying a browser session with domcast.
---

# domcast

`domcast` records a web page from outside it, through Chrome's DevTools protocol, into one
self-contained `.dcast` file: the DOM, the CSS, the bytes of the images and fonts the page
loaded, and every change over time. Text stays text, so a recording can be read, searched,
diffed and rewritten without watching it. Canvas, WebGL and MSE video are stored as video
tiles; DRM video can't be captured.

This skill lists what each command does. How you combine them is up to the task.

## Conventions (every command)

- `--json`: stdout is one JSON document; progress and truncation notices go to stderr.
- Exit codes: `0` ok, `2` bad arguments (flag value, selector, time range), `3` not found
  (file, node id, selector match, session), `4` output exists, `5` browser/CDP failure
  (retryable), `6` a policy check failed (`--verify-no-pii`).
- Errors under `--json`: `{"ok": false, "error": {"code", "message", "hint", "retryable", "next_commands"?}}`.
  `next_commands`, when present, lists commands that usually resolve the error.
- Commands that write a `.dcast` take `-o out.dcast` or `--in-place` and never overwrite without
  `--force`. `opt`, `patch`, `edit` and `annotate` take `--dry-run`.
- Times are `4.2s`, `500ms`, `1m30s`; ranges are `start..end`. Node ids print as `n42`.
- `domcast <command> --help` is the full flag list for the binary you have.

## The commands

| Command | What it does | Reference |
|---|---|---|
| `rec` | record a page: launch Chrome, attach with `--cdp`, or run `-- <cmd>` while recording | [record](references/record.md) |
| `start` / `mark` / `stop` | the same recorder as a background session, with named markers | [record](references/record.md) |
| `repair` | rebuild the `.dcast` of a killed recording from its journal | [record](references/record.md) |
| `inspect` | summary; the DOM at a moment (`--at`); changes between moments (`--diff`); `--search`; assets; console/network; a Playwright test | [read](references/read.md) |
| `diff` | two recordings, or two moments, compared element by element | [read](references/read.md) |
| `annotate` | data-only notes, chapters and callouts on the timeline | [read](references/read.md) |
| `patch` | rewrite or redact content at every moment in the file; `--verify-no-pii` | [change](references/change.md) |
| `edit`, `concat` | trim, cut, speed, compress idle time, audio; join files | [change](references/change.md) |
| `opt` | dedupe assets, WebP, subset fonts, rebalance keyframes; never makes a file bigger | [change](references/change.md) |
| `export` | standalone `.html`, `.mp4`/`.webm`/`.gif`, a Markdown page of steps, or one moment as static HTML | [export and play](references/export-and-play.md) |
| `play` | open recordings in a native window, or `--browser` | [export and play](references/export-and-play.md) |
| `verify` | check structure and sanitization; `--browser` replays it; `--live` records a URL and compares | [export and play](references/export-and-play.md) |
| `mcp` | the same tools over MCP (stdio) | below |

Experimental, off by default and not part of v1: live streaming (`live`, `rec --stream`, `play ws://…`).
It needs `--experimental` on the command or `DOMCAST_EXPERIMENTAL=1`; see [record](references/record.md).

## Facts that matter when reading or sharing a recording

- `inspect` output is sized for a context window: the summary is short, `--at` is an
  accessibility-style tree capped by `--depth` (6) and `--max-chars` (8000), and stderr says when
  it truncated. `--selector`, `--around n42` and `--raw-html` narrow or widen it.
- Recordings made by `rec` end with a `self_check` (replay vs the browser's final DOM) in the
  `--json` output.
- What's in a recording by default: the page's text and form values, except that password,
  credit-card (`autocomplete=cc-*`) and one-time-code inputs are masked by the recorder.
  `--trace` adds console messages and network requests (authorization and cookie headers
  stripped).
- `patch` changes the file itself, at every moment (§ [change](references/change.md)). To check
  that a string is gone, search the output: `domcast inspect out.dcast --search "text"` should
  return `[]`. `--verify-no-pii` checks for emails, JWTs, API keys and card numbers.
- Pixels (images, tiles, canvas bitmaps) can't be text-redacted; a selector rule
  (`patch --redact <sel>`) drops them from the element it covers.

## MCP

`domcast mcp` serves `record_start`, `record_mark`, `record_stop`, `inspect`, `diff`,
`annotate`, `search`, `patch` and `export` over stdio. Results are the CLI's `--json` output.
Arguments are data (no value may start with `-`), and file paths must stay inside
`DOMCAST_MCP_ROOT` (default: the server's working directory).

```json
{ "mcpServers": { "domcast": { "command": "domcast", "args": ["mcp"] } } }
```
