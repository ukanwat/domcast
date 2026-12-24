# Reading: `inspect`, `diff`, `annotate`

## `inspect`

One command, several views. Each prints text, or JSON with `--json`.

| Flags | Output |
|---|---|
| (none) | summary: title, url, duration, viewport, pages, clicks, console errors, failed requests, markers, stats |
| `--fields meta,pages,clicks,errors,network,markers,stats` | only those parts of the summary |
| `--at <t>` | the DOM at that moment as an accessibility-style tree with node ids |
| `--at <t> --selector <css>` / `--around n42` | just that part of the tree |
| `--at <t> --boxes` / `--styles` | add boxes / a style summary to each node |
| `--at <t> --depth N --max-chars N` | tree size (defaults 6 and 8000) |
| `--at <t> --raw-html` | HTML instead of the tree |
| `--diff t1..t2` | what changed between two moments |
| `--search <text>` | every moment and node where the text appears: `[{t_ms, node_id, snippet}]` |
| `--assets` | the asset table: hash, mime, bytes, original URL |
| `--console`, `--network` | recorded traces (only in recordings made with `--trace`) |
| `--to-playwright [-o file]` | a Playwright test that repeats the recorded interactions |

A click in the summary looks like this (`--json`):

```json
{"t_ms": 2111, "node_id": 31, "selector": "#new", "label": "What needs doing?", "x": 467, "y": 181,
 "loc": {"role": "textbox", "name": "What needs doing?", "label": "What needs doing?", "css": "#new"}}
```

And `--at`:

```text
@9.50s http://127.0.0.1:8731/ (1000x640)
- main "todos A tiny local app, recorded with domcast. Add Write the format spec docs R…" [node=n19]
  - heading "todos" [node=n21]
  - form "Add" [node=n29]
    - textbox "What needs doing?" value="" [node=n31]
    - button "Add" [node=n34]
  - list "…" [node=n38]
    - listitem "Write the format spec docs" [node=n112]
      - checkbox checked=true [node=n113]
```

When the tree is cut, stderr says so. Typed values appear as they were at that moment, so
`--search` finds each half-typed state too.

## `diff`

Compares two recordings, or two moments of one (`--at-a`, `--at-b`; default: each file's final
state), as pages. Elements are matched by `id`, test id, or role plus accessible name, never by
node id, so recordings from different sessions line up.

```bash
domcast diff a.dcast b.dcast --json
domcast diff run.dcast run.dcast --at-a 6s --at-b 8s --json
```

JSON: `{ a, b, identical, summary, changes[], assets{added,removed,changed}, styles{added,removed}, truncated }`.
Each change has `op` (`added`, `removed`, `changed`, `text`), a CSS-like `path`, `role`, `name`
and what differs. `--max-changes` caps the list (default 200; the summary counts stay complete).
Exit 0 whether or not they differ.

## `annotate`

Data-only annotations on the timeline. Players expose them and never draw them.

```bash
domcast annotate run.dcast add --at 3.2s --dur 2s --kind callout --text "Saved" --selector "#toast" --in-place
domcast annotate run.dcast list --json                  # {"annotations": [{id, t, dur?, kind, text, target?, meta?}]}
domcast annotate run.dcast rm a1 --in-place
```

Kinds: `note`, `chapter`, `callout`. `--target n42` ties an annotation to a node present at
`--at`; `--meta '<json>'` carries anything else. `edit` moves annotations with the timeline.

## Examples

```bash
# Console errors and failed requests of a recording, as JSON
domcast inspect run.dcast --fields errors,network --json

# The modal at the moment of the second click
t=$(domcast inspect run.dcast --json | jq -r '.clicks[1].t_ms')
domcast inspect run.dcast --at "${t}ms" --selector "[role=dialog]"

# When did "Payment failed" first appear?
domcast inspect run.dcast --search "Payment failed" --json | jq '.[0].t_ms'

# What a deploy changed on a page: record before and after, then
domcast diff before.dcast after.dcast --json | jq .summary
```
