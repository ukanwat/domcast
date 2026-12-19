---
title: concat
description: Join recordings.
sidebar:
  order: 9
---

Joins recordings into one timeline, in order. Each input keeps its own pages; the result's
`pages` list covers all of them.

## Examples

```sh
domcast concat part1.dcast part2.dcast -o both.dcast --json
```

## Reference

```text
$ domcast concat --help
Concatenate multiple .dcast recordings into one seamless timeline

Usage: domcast concat [OPTIONS] --out <OUT> <INPUTS>...

Arguments:
  <INPUTS>...  Input .dcast archives in playback order

Options:
  -o, --out <OUT>        Output merged .dcast path
```
