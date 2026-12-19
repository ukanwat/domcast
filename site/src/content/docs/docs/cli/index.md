---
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
| [`play`](play/) | preview locally |
| [`inspect`](inspect/) | summary, DOM at a time, diff, assets, traces, Playwright test |
| [search](search/) | find text anywhere in the timeline |
| [`patch`](patch/) | rewrite or redact the file |
| [`edit`](edit/) | trim, cut, speed, idle, audio |
| [`concat`](concat/) | join recordings |
| [`opt`](opt/) | make a file smaller |
| [`export`](export/) | html, mp4, webm, gif, markdown |
| [`verify`](verify/) | check a file, replay it, compare with a live page |
| [`mcp`, `skill`](mcp/) | for agents |

<!-- TODO(merge): add `diff`, `annotate` (w3-primitives) and `live` (w25-stream) rows after merging, then re-run the generator. -->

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
