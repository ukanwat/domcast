---
title: play
description: Preview locally.
sidebar:
  order: 2
---

Serves a recording on a local port with the player, for looking at it in a browser.
`--watch` reloads when the file (or `--wrapper`) changes.

<!-- TODO(merge): the native viewer (`domcast play` from the w2-viewer branch) may replace this page's behaviour; re-run docs/gen.py after merging. -->

## Examples

```sh
domcast play demo.dcast --open
domcast play demo.dcast --port 0 --watch --wrapper ./my-page.html
```

## Reference

```text
$ domcast play --help
Start local preview server with live-reload SSE

Usage: domcast play [OPTIONS] <INPUT>

Arguments:
  <INPUT>  Input .dcast archive

Options:
      --port <PORT>        Local port (0 for ephemeral) [default: 4173]
      --open               Open browser automatically
      --watch              Watch .dcast and wrapper files for live reload via SSE
      --wrapper <WRAPPER>  Optional custom wrapper HTML file
```
