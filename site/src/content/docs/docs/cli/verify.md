---
title: verify
description: Check a recording.
sidebar:
  order: 14
---

Checks a file's structure and sanitization (no scripts or event handlers survive).
`--browser` also replays it in headless Chrome and reports broken images, failed fonts, web fonts the page had and the replay lacks, console
errors and seek time, and checks that every pixel tile (canvas, WebGL, MSE video) shows its
recorded pixels while it is on screen, and that playback and seek reach the same page. A replay that
gets stuck is reported with the time it got to; verify never waits for it. `--player <player.min.js>` replays with the bundle you ship (and the
`media.min.js` next to it) instead of the built-in one. `--live <url>` records a page for `--duration` and checks that replaying the
recording gives back the page's final DOM (node count, structure, text).

## Examples

```sh
domcast verify demo.dcast --json
domcast verify demo.dcast --browser --json
domcast verify demo.dcast --browser --player ./public/player.min.js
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
      --player <PLAYER_JS>   With --browser: replay with this player bundle (the one you ship) instead of the built-in one; a `media.min.js` next to it is served too, as a site would
      --live [<URL>]         Record URL (or the attached --cdp tab when URL is omitted) for --duration and check that replaying the recording reproduces the page's final DOM (node count, structure, text)
      --duration <DURATION>  Recording length for --live [default: 3s]
      --cdp <CDP>            Existing browser for --live
      --target <TARGET>      Tab on --cdp for --live: target id or URL/title substring
```
