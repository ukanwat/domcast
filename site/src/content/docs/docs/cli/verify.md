---
title: verify
description: Check a recording.
sidebar:
  order: 10
---

Checks a file's structure and sanitization (no scripts or event handlers survive).
`--browser` also replays it in headless Chrome and reports broken images, failed fonts, console
errors and seek time. `--live <url>` records a page for `--duration` and checks that replaying the
recording gives back the page's final DOM (node count, structure, text).

## Examples

```sh
domcast verify demo.dcast --json
domcast verify demo.dcast --browser --json
domcast verify --live https://text.npr.org --duration 3s --json
```

## Reference

```text
$ domcast verify --help
Verify structural invariants, sanitization, and optional live headless Chrome replay

Usage: domcast verify [OPTIONS] [INPUT]

Arguments:
  [INPUT]  Input .dcast archive

Options:
      --browser              Also replay in headless Chrome to check images, fonts, console/CSP errors, and seek latency
      --live [<URL>]         Record URL (or the attached --cdp tab when URL is omitted) for --duration and check that replaying the recording reproduces the page's final DOM (node count, structure, text)
      --duration <DURATION>  Recording length for --live [default: 3s]
      --cdp <CDP>            Existing browser for --live
      --target <TARGET>      Tab on --cdp for --live: target id or URL/title substring
```
