# domcast docs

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
