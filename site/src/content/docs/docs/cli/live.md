---
title: live
description: Stream and drive a browser.
sidebar:
  order: 13
---

`rec --stream` sends the recording over a WebSocket as it's made: the same events as the
file, so a saved stream is a normal recording, and `-o` saves it while streaming. Every viewer
needs the token (random and printed unless `--token`), and browser pages may connect only from the
stream's own host or an `--allow-origin` origin. With `--control-token` (a second token) one viewer
at a time can take over the browser. See [streaming](../../streaming/) for what it does and its limits.

`domcast live` runs a headless browser and serves a viewer page with a URL bar, so you can drive the
browser from a normal tab. It exits when no viewer has been connected for `--idle-exit`, or after
`--deadline`. The viewer page is on the stream port + 1; behind a proxy that gives each port its
own host (a sandbox preview URL), pass the page's origin with `--allow-origin` and add
`&ws=wss://<stream host>/` to the page URL's `#t=…` fragment.

## Examples

```sh
domcast rec https://example.com --stream                    # prints ws://127.0.0.1:4174/?t=<token>
domcast rec https://example.com --stream -o run.dcast --redact rules.json
domcast play 'ws://127.0.0.1:4174/?t=<token>'               # watch it in the browser
domcast live https://example.com
domcast live --host 0.0.0.0 --allow-origin https://8788-<id>.preview.example   # behind a preview proxy
```

## Reference

```text
$ domcast live --help
Drive a headless browser from a normal tab: live stream + viewer page with a URL bar

Usage: domcast live [OPTIONS] [URL]

Arguments:
  [URL]  Start URL (default https://example.com)

Options:
      --port <PORT>            Stream port; the viewer page is served on the next port [default: 8787]
      --host <HOST>            Interface to bind (127.0.0.1; use 0.0.0.0 only behind a proxy such as a sandbox preview) [default: 127.0.0.1]
      --idle-exit <IDLE_EXIT>  Exit when no viewer has been connected for this long [default: 10m]
      --deadline <DEADLINE>    Exit after this long regardless [default: 120m]
      --headed                 Show the browser window
      --allow-origin <ORIGIN>  A browser origin (scheme://host[:port]) whose pages may connect to the stream, besides pages on the stream's own host, e.g. a sandbox preview URL of the viewer page (repeatable)
```
