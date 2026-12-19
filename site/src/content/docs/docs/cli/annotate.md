---
title: annotate
description: Notes on the timeline.
sidebar:
  order: 5
---

Adds data-only annotations (`note`, `chapter`, `callout`) to a recording's timeline. Each has a
start, an optional duration, text, and optionally a target node or selector. Players expose them
(`annotations()` in `@domcast/player/extras`, and `annotation` events) but never paint them, so
how they look is up to the page that embeds the player. `list` shows them, `rm` removes them by
id. Edits (`trim`, `cut`, `speed`) move annotations with the timeline.

## Examples

```sh
domcast annotate demo.dcast add --at 3.2s --dur 2s --kind callout --text "Click here" --selector "#buy" --in-place
domcast annotate demo.dcast list --json
domcast annotate demo.dcast rm a1 --in-place
```

## Reference

```text
$ domcast annotate --help
Add, list, or remove data-only annotations (note | chapter | callout)

Usage: domcast annotate [OPTIONS] <INPUT> <COMMAND>

Commands:
  add   Add an annotation (data only; players expose it, never paint it)
  list  List annotations
  rm    Remove annotations by id
  help  Print this message or the help of the given subcommand(s)

Arguments:
  <INPUT>  Input .dcast archive

Options:
```

```text
$ domcast annotate FILE add --help
Add an annotation (data only; players expose it, never paint it)

Usage: domcast annotate <INPUT> add [OPTIONS] --at <AT> --text <TEXT>

Options:
      --at <AT>              Start time (e.g. 3.2s)
      --dur <DUR>            Duration (e.g. 2s); omit for a point annotation
      --kind <KIND>          note | chapter | callout [default: note]
      --text <TEXT>          Annotation text
      --target <TARGET>      Target node id at --at (e.g. n42)
      --selector <SELECTOR>  Target CSS selector
      --id <ID>              Explicit id (default: next free a<N>)
      --meta <META>          Free-form JSON metadata
  -o, --out <OUT>            Output .dcast path
      --in-place             Rewrite the input file
      --dry-run              Report what would change without writing
```
