---
title: export
description: Html, mp4, webm, gif, markdown.
sidebar:
  order: 11
---

Turns a recording into something else, picked by the output extension (or `--to`):

- `.html`: one standalone file with the player and the recording inlined (`--wrapper page.html`
  makes your page the file, with its local scripts and stylesheets inlined too;
  `--no-controls`, `--no-search` turn those off in the default page);
- `.mp4` / `.webm` / `.gif`: rendered frame by frame in headless Chrome (`--fps`, `--size`, `--dpr`);
  `--wrapper` renders your own HTML page around the player, which must expose
  `window.__domcastRender(ms)`;
- `.md`: a Markdown page of steps, each with a cropped screenshot (`--crop-pad`).

`--at <time>` freezes one moment as a static, script-free HTML page instead of a player
(experimental: `--viewport WxH` and `--theme light|dark` lay it out for another screen).

## Examples

```sh
domcast export demo.dcast -o demo.html
domcast export demo.dcast --at 3.2s -o moment.html
domcast export demo.dcast -o demo.gif --fps 12 --size 800x512
domcast export demo.dcast -o demo.mp4 --fps 30 --dpr 2
domcast export demo.dcast -o guide.md
```

## Reference

```text
$ domcast export --help
Export .dcast to standalone .html, .mp4, .webm, .gif, or Markdown SOP (.md)

Usage: domcast export [OPTIONS] --out <OUT> <INPUT>

Arguments:
  <INPUT>  Input .dcast archive

Options:
  -o, --out <OUT>            Output path (.html, .mp4, .webm, .gif, .md)
      --to <TO>              Explicit output format override (html|mp4|webm|gif|md|guide)
      --wrapper <WRAPPER>    Custom wrapper HTML scene (supports window.__domcastRender(ms))
      --fps <FPS>            Frames per second for video/GIF export [default: 30]
      --size <SIZE>          Output dimensions WxH (e.g. 1280x720)
      --dpr <DPR>            Device pixel ratio / scale factor
      --copy-mode            Enable text selection/copy mode in exported HTML player
      --no-controls          Hide the playback controls in the exported HTML player (shown by default)
      --no-search            Turn off timeline search in the exported HTML player (on by default)
      --autoplay             Autoplay in exported HTML player
      --loop                 Loop playback in exported HTML player
      --title <TITLE>        Custom title for exported HTML bundle
      --crop-pad <CROP_PAD>  Padding (px) around target elements in Markdown guide crops [default: 48]
      --at <AT>              Freeze this moment (e.g. 3.2s) as a static, script-free HTML page instead of a player
      --viewport <VIEWPORT>  Experimental: lay the page out at another viewport (WxH) (html only)
      --theme <THEME>        Experimental: replay with another color scheme, light|dark (html only)
```
