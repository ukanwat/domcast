---
title: repair
description: Recover a killed recording.
sidebar:
  order: 12
---

While `rec -o out.dcast` records, it journals the events and assets to
`out.dcast.journal` (a background session keeps its journal in the sessions directory), already
redacted with the `--redact` rules. A normal stop writes the `.dcast` and deletes the journal.
If the recorder is killed (SIGKILL, an agent's timeout, a crash), `repair` turns the journal into a
`.dcast` up to the moment of the kill. The result passes `verify`, or nothing is written.
`recovered.complete` says whether the journal reached a normal end.

## Examples

```sh
domcast repair out.dcast.journal --json
# {"ok": true, "file": "out.dcast", "recovered": {"complete": false, "events": 412, "end_ms": 9870, …}}
domcast repair out.dcast.journal -o recovered.dcast
```

## Reference

```text
$ domcast repair --help
Recover the .dcast of an interrupted recording from its journal (`<out>.dcast.journal`)

Usage: domcast repair [OPTIONS] <INPUT>

Arguments:
  <INPUT>  The journal a killed `rec` left (`<out>.dcast.journal`)

Options:
  -o, --out <OUT>        Output .dcast path (default: the journal's path without `.journal`)
```
