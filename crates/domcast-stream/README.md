# domcast-stream

Live streaming for `domcast`: the recording's events go out over a WebSocket as they are produced. A stream is the file's event sequence, so a tee'd `.dcast` is the same events.

```sh
domcast rec https://example.com --stream                      # ws://127.0.0.1:4174/ (loopback, no token)
domcast rec https://example.com --stream 0.0.0.0:4174 --token T --control-token C -o run.dcast
domcast play 'ws://127.0.0.1:4174/?t=T'                       # local viewer page
```

`domcast live <url> [--port 8787] [--host 127.0.0.1]` runs a headless browser that you drive from a normal tab. It prints `http://127.0.0.1:8788/#t=TOKEN`; open that URL. The page has a URL bar, back/forward/reload, the player in control mode sized to the window, and a latency/bandwidth readout. The control token is random and travels in the URL fragment. The process exits after 10 min with no viewer or at a 120 min deadline. Behind a preview proxy, run it with `--host 0.0.0.0` and give the page the stream's public URL: `#t=TOKEN&ws=wss://…`.

In a page: `import "@domcast/player/live"`, then `createPlayer(el, { src: "ws://…" })` or `<domcast-player src="ws://…">`. `player-live.min.js` is the standalone bundle.

## Pipeline

```text
engine ──▶ ArchiveSink ──Tap──▶ StreamTap ──▶ Publisher ──▶ Hub ──▶ StreamServer ──▶ viewers
              ▲                                   │
              └──────── published events ─────────┘   (the file is built from these)
```

- **`Publisher`** (sans-IO) turns raw engine events into published ones. It applies `patch` redaction rules event by event (`domcast_opt::LivePatch`, which gives the same results as `patch` on the finished file). It masks sensitive inputs: `type=password`, or an `autocomplete` of `cc-*`, `current-password`, `new-password` or `one-time-code`. Both the `value` attribute and the live value are masked, in keyframes, mutations and `inp` events. It packs known asset URLs as `dcast://a/<hash>` with the archive packer's own rewrite functions, then sanitizes. A reference to bytes that haven't arrived yet stays pending; when the bytes come, a fix-up `mut`/`css` event re-points it.
- **`Hub`** (sans-IO) assigns the seq and keeps a 60 s ring of frames, the current state (`VirtualDom`), the asset store, one send queue per viewer, and the controller.
- **`StreamServer`** (tokio-tungstenite) handles token auth, one writer and one reader per viewer, and a PING every second. It doesn't check Host or Origin, because preview proxies rewrite Host. Without `--token` it refuses any non-loopback address.

## Wire format

Every frame is `[u8 type][u32 seq LE][payload]`. A JSON payload is gzipped when it's 512 B or more; readers detect gzip by its `1f 8b` magic.

| type | dir | payload |
|---|---|---|
| `0x01 HELLO` | S→C | `{v, meta, serverTime, seqHead, t0, clientId, canControl, controller}` |
| `0x02 KF` | S→C | one `kf` event, the same JSON as in `.dcast` |
| `0x03 EVENTS` | S→C | `[[t, code, payload], …]` |
| `0x04 ASSET` | S→C | `[u32 len][{hash, mime, off, total}][bytes]`, chunks of 256 KB or less |
| `0x05 PING` / `0x06 PONG` | both | the receiver echoes the PING's fields and adds `serverTime` (server PINGs also carry `t0`) |
| `0x07 END` | S→C | `{durationMs}`, then the socket closes |
| `0x10 RESUME` | C→S | `{lastSeq, have: [hash…]}`, the client's first frame (the server waits up to 1 s for it) |
| `0x11 HAVE` | C→S | `{have}` |
| `0x20 INPUT` | C→S | `[{k:"mouse"\|"wheel"\|"key"\|"text", …}]`, sent only by the controller |
| `0x21 CONTROL_REQUEST` / `0x23 CONTROL_RELEASE` | C→S | `{}` |
| `0x22 CONTROL_GRANT` | S→C | `{holder, you}`, sent to every viewer whenever control changes |
| `0x24 NAV` | C→S | `{op: navigate\|back\|forward\|reload, url?}`, controller only; http(s) only; recorded as a `control` mark |
| `0x25 VIEWPORT` | C→S | `{w, h}`, controller only; the engine resizes the page and records a `vp` event |

## Join, resume, backpressure

- **Join or resume.** If the ring still holds `lastSeq + 1`, the viewer gets the missing frames. Otherwise it gets a keyframe of the current state at the head seq, plus `scr`/`can`/`ptr` events for state a keyframe can't hold, then the tail. Assets in `have` aren't sent.
- **Ordering of assets.** An asset is sent before the first frame on that connection that needs it. Assets go in a second lane, chunked and interleaved with frames that don't wait on them.
- **Slow viewers.** If a viewer's queued frames exceed 4 MB, or its oldest sendable frame is more than 2 s old, its backlog is dropped and new frames are skipped. Once its socket drains, it gets the then-current state as one keyframe. The queue stays bounded and the viewer never replays stale history.

## Takeover

The `--control-token` scope allows one controller at a time. Only `Input.dispatchMouseEvent`, `Input.dispatchKeyEvent` and `Input.insertText` with validated fields reach CDP. Grants and releases are recorded as `mark` events named `control`, and also printed to stderr.

## Tests

- **Unit tests** (`cargo test -p domcast-stream --lib`): framing, gzip sniffing, chunking, redaction across events, sensitive-input masking, late-asset fix-ups, late join with `HAVE`, ring resume and its fallback, backpressure bounds with exact catch-up state, the single controller, and token scopes.
- **`tests/live_e2e.rs`** runs in headless Chrome and writes artifacts to `target/stream-e2e/`. It checks:
  - the viewer's DOM matches the stream state at the same seq, mid-run;
  - the viewer, the hub head and the live page all match at the end;
  - the tee'd file matches the stream event for event;
  - a takeover can type into the page;
  - passwords, card numbers and redacted text never reach the wire or the file;
  - a late `<domcast-player>` joins correctly.

  It also measures latency directly and through an in-process delay proxy, and saves a side-by-side screenshot.
