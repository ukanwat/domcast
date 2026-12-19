# domcast-stream

**Experimental, not part of the v1 feature set.** The CLI starts a stream only with `--experimental` on the command or `DOMCAST_EXPERIMENTAL=1`.

Live streaming for `domcast`, built on top of the core: the recording's events go out over a WebSocket as they are produced. The stream observes the recording and never changes it: `rec --stream -o f` saves the same file as `rec -o f`. The core crates don't depend on it; the CLI includes it through its `stream` cargo feature (on by default; `cargo build -p domcast-cli --no-default-features` builds without `--stream` and `domcast live`).

```sh
domcast rec https://example.com --experimental --stream         # ws://127.0.0.1:4174/?t=<random token>
domcast rec https://example.com --experimental --stream 0.0.0.0:4174 --token T --control-token C -o run.dcast
domcast play --experimental 'ws://127.0.0.1:4174/?t=T'         # local viewer page
```

`domcast live <url> --experimental [--port 8787] [--host 127.0.0.1]` runs a headless browser that you drive from a normal tab. It prints `http://127.0.0.1:8788/#t=TOKEN`; open that URL. The page has a URL bar, back/forward/reload, the player in control mode sized to the window, and a latency/bandwidth readout. The control token is random and travels in the URL fragment. The process exits after 10 min with no viewer or at a 120 min deadline. Behind a preview proxy, run it with `--host 0.0.0.0` and give the page the stream's public URL: `#t=TOKEN&ws=wss://…`.

In a page: `import "@domcast/player/live"`, then `createPlayer(el, { src: "ws://…" })` or `<domcast-player src="ws://…">`. `player-live.min.js` is the standalone bundle.

## Pipeline

```text
engine ──▶ ArchiveSink ──▶ .dcast (packed and `patch`ed with the --redact rules at stop)
              │
              └─Tap──▶ StreamTap ──▶ Publisher ──▶ Hub ──▶ StreamServer ──▶ viewers
```

- **`Publisher`** (sans-IO) turns raw engine events into published ones. It applies `patch` redaction rules event by event and to text assets (`domcast_opt::LivePatch`: `patch`'s code, without reaching back; see STREAM.md for the two rules that make that safe). Sensitive inputs arrive masked by the engine. It packs known asset URLs as `dcast://a/<hash>` with the archive packer's own rewrite functions, then sanitizes. A reference to bytes that haven't arrived yet stays pending; when the bytes come, a fix-up `mut`/`css` event re-points it.
- **`Hub`** (sans-IO) assigns the seq and keeps a 60 s ring of frames, the current state (`VirtualDom`), the asset store, one send queue per viewer, and the controller.
- **`StreamServer`** (tokio-tungstenite) handles auth, one writer and one reader per viewer, and a PING every second. A token is always required (random when not given); the control token is a separate one. A browser page may connect only from the stream's own host or an `--allow-origin` origin.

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
| `0x12 WANT` | C→S | `{want: [hash…]}`: missing assets, most urgent first (fonts, then the viewport's, top to bottom); they move to the front of this viewer's asset lane |
| `0x13 GOT` | C→S | `{n}`: asset bytes received so far; a viewer that sends it gets assets paced to 384 KB in flight |
| `0x20 INPUT` | C→S | `{s, in: [{k:"mouse"\|"wheel"\|"key"\|"text", …}]}` (`s` = per-connection input seq; a bare array is accepted too), sent only by the controller |
| `0x21 CONTROL_REQUEST` / `0x23 CONTROL_RELEASE` | C→S | `{}` |
| `0x22 CONTROL_GRANT` | S→C | `{holder, you}`, sent to every viewer whenever control changes |
| `0x24 NAV` | C→S | `{op: navigate\|back\|forward\|reload, url?}`, controller only; http(s) only; recorded as a `control` mark |
| `0x25 VIEWPORT` | C→S | `{w, h}`, controller only; the engine resizes the page and records a `vp` event |
| `0x26 INPUT_TIMING` | S→C | `{s, recv, disp}`: when input `s` arrived and was dispatched (server wall ms; measurement) |
| `0x27 ACK` | S→C | `{s, seq}`: the state as of frame `seq` (`null` = now) reflects every input up to `s`, including the page's reaction; it is sent just before that frame |

## Join, resume, backpressure

- **Join or resume.** If the ring still holds `lastSeq + 1`, the viewer gets the missing frames. Otherwise it gets a keyframe of the current state at the head seq, plus `scr`/`can`/`ptr` events for state a keyframe can't hold, then the tail. Assets in `have` aren't sent.
- **Frames never wait for assets.** A page appears as soon as its frame arrives; its assets follow in a second lane, in chunks of 64 KB or less that alternate with frames, in the order the viewer asks for (`WANT`) and paced by `GOT`. The viewer points `dcast://a/<hash>` references at the bytes when they land (no wire events). Assets still queued for a document the viewer has left are dropped.
- **One frame per state read.** The engine brackets each read's events (`on_read_result`), and the stream sends them as one `EVENTS` frame. A refresh keyframe of the document connected viewers already show is sent as the events that reproduce it exactly (checked), so the replica is updated in place; joining viewers and the file still get keyframes.
- **Slow viewers.** If a viewer's queued frames exceed 4 MB, or its oldest sendable frame is more than 2 s old, its backlog is dropped and new frames are skipped. Once its socket drains, it gets the then-current state as one keyframe. The queue stays bounded and the viewer never replays stale history.

## Takeover

Live control is local-first: the viewer's pointer, hover, selection, typing echo and wheel scroll show at once in the replica, and the page's acked state reconciles them (STREAM.md, "Local-first replica: rules and invariants"). Input is dispatched with state reads paused, so each read is wholly before or after it, and `ACK` names the first read after the page reacted. `domcast live` records with `ReadPacing::INTERACTIVE` and smooth scrolling off; `rec` records the same whatever its stream flags.

The `--control-token` scope allows one controller at a time. Only `Input.dispatchMouseEvent`, `Input.dispatchKeyEvent` and `Input.insertText` with validated fields reach CDP. Grants and releases are recorded as `mark` events named `control`, and also printed to stderr.

## Tests

- **Unit tests** (`cargo test -p domcast-stream --lib`): framing, gzip sniffing, chunking, redaction across events (including selectors that match only through ancestors, nodes added later, and elements that start matching), masking left to the engine, late-asset fix-ups, late join with `HAVE`, ring resume and its fallback, backpressure bounds with exact catch-up state, frames passing assets, asset pacing, refresh keyframes as diffs, the single controller, and token scopes, origins and random tokens. `tests/tee.rs` (sans-IO): the same events give byte-identical files with and without a stream, and a viewer gets no seeded secret, not even a typed prefix.
- **`tests/live_e2e.rs`** runs in headless Chrome and writes artifacts to `target/stream-e2e/`. It checks:
  - the viewer's DOM matches the stream state at the same seq, mid-run;
  - the viewer, the hub head and the live page all match at the end;
  - the file and the stream end in the same state;
  - a takeover can type into the page;
  - passwords, card numbers and redacted text never reach the wire or the file;
  - a late `<domcast-player>` joins correctly.

  It also measures latency directly and through an in-process delay proxy, and saves a side-by-side screenshot.
