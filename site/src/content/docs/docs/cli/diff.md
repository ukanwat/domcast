---
title: diff
description: What changed between two recordings.
sidebar:
  order: 4
---

Compares two recordings, or two moments of one, as a page: elements added, removed and changed,
text, form state, assets and stylesheets. Elements are matched by id, test id, or role plus
accessible name, never by node ids, so two separate recordings of the same app line up. Read
`identical` first, then `summary`, then `changes`. Exit `0` either way; `--json` for the full
report. `--max-changes` caps the listed DOM changes (the summary counts stay complete).

## Examples

```sh
domcast diff before.dcast after.dcast
domcast diff demo.dcast demo.dcast --at-a 6s --at-b 8s --json
domcast diff main.dcast branch.dcast --json | jq .summary
```

## Reference

```text
$ domcast diff --help
Semantic diff between two recordings (or two moments): elements, text, assets, styles

Usage: domcast diff [OPTIONS] <A> <B>

Arguments:
  <A>  Recording A (before)
  <B>  Recording B (after); may be the same file as A with different --at-a/--at-b

Options:
      --at-a <AT_A>                Moment of A to compare (default: A's final state)
      --at-b <AT_B>                Moment of B to compare (default: B's final state)
      --max-changes <MAX_CHANGES>  Maximum DOM changes listed (summary counts stay complete) [default: 200]
```
