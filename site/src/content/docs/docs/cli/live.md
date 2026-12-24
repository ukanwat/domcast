---
title: live (experimental)
description: Stream and drive a browser.
sidebar:
  order: 13
  hidden: true
---

:::caution[Experimental]
Live streaming is experimental and not part of the v1 feature set, which is recording and replay. It
may change or go away. `domcast live`, `rec --stream` and `play ws://…` refuse to start (exit 2)
unless you add `--experimental` to the command or set `DOMCAST_EXPERIMENTAL=1`.
:::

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
domcast rec https://example.com --experimental --stream     # prints ws://127.0.0.1:4174/?t=<token>
domcast rec https://example.com --experimental --stream -o run.dcast --redact rules.json
domcast play --experimental 'ws://127.0.0.1:4174/?t=<token>' # watch it in the browser
domcast live https://example.com --experimental
DOMCAST_EXPERIMENTAL=1 domcast live https://example.com     # the same, by environment
domcast live --experimental --host 0.0.0.0 --allow-origin https://8788-<id>.preview.example   # behind a preview proxy
```

## Reference

```text
$ domcast live --help
[experimental] Drive a headless browser from a normal tab: live stream + viewer page with a URL bar

Not part of the v1 feature set: needs `--experimental` or DOMCAST_EXPERIMENTAL=1.

Video and canvas play as real-time tracks at the link's rate. Sound needs a PulseAudio server for the user (or PipeWire's pulse server) with `pactl` and `parec` (Debian/Ubuntu: `apt install pulseaudio pulseaudio-utils`, then `pulseaudio --start --exit-idle-time=-1`); without one the session runs silent and says so.

Usage: domcast live [OPTIONS] [URL]

Arguments:
  [URL]
          Start URL (default https://example.com)

Options:
      --experimental
          Turn on live streaming, which is experimental and not part of the v1 feature set (or set DOMCAST_EXPERIMENTAL=1)

          Emit machine-readable JSON only to stdout

      --port <PORT>
          Stream port; the viewer page is served on the next port
          
          [default: 8787]

          Suppress non-error progress output on stderr

      --host <HOST>
          Interface to bind (127.0.0.1; use 0.0.0.0 only behind a proxy such as a sandbox preview)
          
          [default: 127.0.0.1]

          Enable verbose diagnostic logging on stderr

          Allow overwriting existing output files

      --idle-exit <IDLE_EXIT>
          Exit when no viewer has been connected for this long
          
          [default: 10m]

          Explicit path to domcast TOML config file

      --deadline <DEADLINE>
          Exit after this long regardless
          
          [default: 120m]

      --headed
          Show the browser window

          Write recordings with the timeline as plain gzipped JSON, which players and tools before 1.1 read too (bigger files)

      --no-platform-fonts
          Don't pack the platform (system) fonts the page's text used: replays then lay text out with the viewer's own fonts for names like Verdana or system-ui (SCHEMA.md §3.3)

      --allow-origin <ORIGIN>
          A browser origin (scheme://host[:port]) whose pages may connect to the stream, besides pages on the stream's own host, e.g. a sandbox preview URL of the viewer page (repeatable)

          Print help (see a summary with '-h')
```
