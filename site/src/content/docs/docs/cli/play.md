---
title: play
description: Watch a recording.
sidebar:
  order: 2
---

Opens recordings in a native window on the OS webview (WKWebView, WebView2, WebKitGTK): one
window per file, no server, no network. With no file it opens an empty window that takes
drag-and-drop and Cmd/Ctrl+O. It's what the `.dcast` file association launches (see
[viewer](../../viewer/)).

`--browser` serves one recording on a local port to your browser instead, and `--watch` reloads
it when the file (or `--wrapper`) changes. With `--wrapper page.html` the page is served with the
files in its directory, the player at `/player.min.js` and the recording at `/recording.dcast`. Builds without the `viewer` cargo feature always do
this.

## Examples

```sh
domcast play demo.dcast
domcast play a.dcast b.dcast --autoplay --loop
domcast play demo.dcast --start 4200 --copy          # paused at 4.2 s, text selectable
domcast play demo.dcast --browser --open
domcast play demo.dcast --browser --port 0 --watch --wrapper ./my-page.html
```

## Reference

```text
$ domcast play --help
Open recordings in a native window (OS webview), or with --browser in a local preview server

Usage: domcast play [OPTIONS] [FILES]...

Arguments:
  [FILES]...  .dcast recordings, one window each (none: an empty window that accepts drag-and-drop), or one live stream URL (ws://host:port/?t=TOKEN; experimental, needs --experimental), which is shown in the browser

Options:
      --experimental       Turn on live streaming, which is experimental and not part of the v1 feature set (or set DOMCAST_EXPERIMENTAL=1)
      --start <START>      Seek here (milliseconds) before the first frame
      --autoplay           Start playing immediately
      --loop               Loop playback
      --copy               Start paused with selectable, copyable text
      --title <TITLE>      Window title (default: the recording's title)
      --size <SIZE>        Window inner size WxH in logical px (default: the recording's viewport)
      --browser            Serve one recording to the browser with live reload instead of opening a window (the only mode in builds without the `viewer` feature)
      --port <PORT>        Local port (0 for ephemeral) (--browser) [default: 4173]
      --open               Open the browser automatically (--browser)
      --watch              Watch .dcast and wrapper files for live reload via SSE (--browser)
      --wrapper <WRAPPER>  Optional custom wrapper HTML file (--browser)
```
