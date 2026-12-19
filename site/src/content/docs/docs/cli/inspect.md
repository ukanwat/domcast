---
title: inspect
description: Read a recording without watching it.
sidebar:
  order: 3
---

Prints what's in a recording as text or JSON, sized for reading by a model:

- no options: a summary (pages, clicks with selectors and accessible names, console errors,
  failed requests, markers);
- `--at <time>`: the DOM at that moment as an accessibility-style tree with node ids
  (`--selector`, `--around`, `--depth`, `--max-chars` to narrow it; `--raw-html` for HTML);
- `--diff t1..t2`: what changed between two moments;
- `--search <text>`: see [search](../search/);
- `--assets`, `--console`, `--network`: the asset table and recorded traces (`rec --trace`);
- `--to-playwright`: a Playwright test that repeats what the user did (clicks, and the values typed
  or chosen in the focused field; changes the page made itself are left out).

To compare two recordings (or two moments of one) element by element, use [diff](../diff/).

## Examples

```sh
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
```

## Reference

```text
$ domcast inspect --help
Token-safe 3-level recording inspection, diff, search, and Playwright export

Usage: domcast inspect [OPTIONS] <INPUT>

Arguments:
  <INPUT>  Input .dcast archive

Options:
      --fields <FIELDS>        Filter summary JSON fields (comma-separated: meta,pages,clicks,errors,network,markers,stats)
      --at <AT>                Inspect DOM snapshot at timestamp (e.g. 4.2s)
      --selector <SELECTOR>    Narrow --at snapshot to CSS selector
      --around <AROUND>        Narrow --at snapshot around node ID (e.g. n42 or 42)
      --boxes                  Include bounding box info hint in --at inspection
      --styles                 Include style summary in --at inspection
      --depth <DEPTH>          Max tree depth for --at inspection [default: 6]
      --max-chars <MAX_CHARS>  Max output characters for --at inspection [default: 8000]
      --raw-html               Output raw HTML instead of semantic tree for --at
      --diff <DIFF>            Semantic diff between two timestamps (`t1..t2`)
      --search <SEARCH>        Search text across the entire timeline
      --assets                 Show asset table size audit
      --console                Show recorded console log events
      --network                Show recorded network trace events
      --to-playwright          Generate a runnable Playwright test reproducing the recording
  -o, --out <OUT>              Optional output path for --to-playwright
```
