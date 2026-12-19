# domcast live streaming — v1 design (draft, 21 Dec)

Goal: watch a browser that runs anywhere (local, CI, a remote sandbox) live in the domcast player, at low latency and low bandwidth, over long distances, with no hosted relay. Same events as a `.dcast` file, so a saved stream is a normal recording.

## Transport
- WebSocket (RFC 6455), binary frames. Works through proxies and preview URLs, and from browsers, Node and Rust.
- Server side: the recorder hosts it (`domcast rec <url> --stream [addr:port] [--token T]`), via an `EventSink` impl. `--stream` can be combined with `-o file.dcast` (tee).
- Client side: `domcast play ws://host:port/?t=T` (native viewer), `<domcast-player src="ws://...">`, and `createPlayer(el, { src: "ws://..." })`.
- Auth: a bearer token in the query string or `Sec-WebSocket-Protocol`. Without `--token`, bind to localhost only.

## Framing
Every frame is `[u8 type][u32 seq LE][payload]`. Payload is gzip JSON (events/meta) or raw bytes (assets).
- `0x01 HELLO` (server→client): `{v:1, meta, serverTime, seqHead}`.
- `0x02 KF`: a keyframe event (same JSON as in `.dcast`).
- `0x03 EVENTS`: a batch `[[t, code, payload], ...]`, coalesced per frame (≤16–50 ms, adaptive).
- `0x04 ASSET`: `{hash, mime}` + bytes. Always sent before the first event that references `dcast://a/<hash>`. Deduped per connection.
- `0x05 PING` / `0x06 PONG`: `{serverTime}` / `{serverTime, clientTime}`, for clock offset + RTT.
- `0x07 END`: the recording stopped (`durationMs`).
- `0x10 RESUME` (client→server): `{lastSeq}`.

## Late join and resume
- On connect the server sends HELLO, then the latest KF, every asset the KF references, then the live tail.
- Server ring buffer: the last N seconds of frames (default 60 s), plus the latest KF.
- On reconnect: RESUME{lastSeq}. If the frames are still buffered, the server replays the gap. Otherwise it sends a fresh KF.
- The engine emits periodic keyframes (state capture already has a heartbeat), so join cost is bounded.

## Backpressure
- A per-client send queue. If it exceeds its threshold (bytes or age > 2 s), drop queued EVENTS and send a fresh KF instead. State capture makes this exact. Viewers never fall behind unboundedly.
- Large assets are chunked (≤256 KB per frame), so they don't block the event frames.

## Player live mode
- Append events as they arrive and follow the head. The user can scrub back within the buffered history, with a "Live" button to rejoin the head.
- Measure latency with `capture t → apply time`, adjusted by the PING clock offset. Expose it as `player.liveStats()` → `{latencyMs p50/p95, bytesPerSec, eventsPerSec, buffered}`.

## Test plan (long distance)
- Daytona sandbox (free credit only; delete immediately) in far regions (US/EU) runs Chrome + `domcast rec --stream`; the Mac viewer connects via the sandbox's exposed port.
- Pages: HN scroll, GitHub, MDN, a React SPA with typing, a heavy animated page.
- Report per page: p50/p95 glass-to-glass latency, bytes/s, events/s, join time, behaviour on packet loss (`tc`/throttled link if available), and visual parity of the live view vs the recorded file.
- Baseline: CDP `Page.startScreencast` JPEG stream over the same link (bytes/s + latency).

## Revisions after his 23:18 brief ("most performant thing possible ... agents in sandboxes ... multiplayer")
- **ONE path, no fast/slow split (his 23:22 'no random logic ... simple and solid'):** a stream is exactly the file's event sequence, sent as it's produced. Latency comes from making state reads cheap, not from a second mechanism: DOM events only mark DIRTY subtrees (*where*), and the engine re-reads just those subtrees from the engine (*what*) and diffs them. Full reads happen only for keyframes/heartbeat. Rule: events say where, reads say what.
- **Content-addressed asset cache:** the viewer keeps assets by hash (IndexedDB/OPFS in the browser, a disk cache in the native viewer). On join, the client sends `HAVE` with known hashes (or a bloom filter), so the server skips them. Rejoins and same-site pages are near-instant.
- **Live redaction:** password inputs are masked by default, and `--redact rules.json` (same rules as `patch`) applies in the sink BEFORE frames leave the machine.
- **Takeover (v1):** an authenticated controller role (token scope `control`) sends `0x20 INPUT` frames (pointer/key/wheel/text) that the server replays with CDP `Input.dispatch*`. There's a single controller with explicit `0x21 CONTROL_REQUEST/GRANT/RELEASE`, and the agent is paused/notified while a human holds control. Viewers are unlimited.
- **Video/canvas (v1, his 23:20 'tiles fine if no other way, best way possible, default works great'):** automatic per-element ladder, no flags needed. (1) `<video>`/`<audio>` with a fetchable src → pack the real media bytes + media state events, so the original plays in sync. (2) Only when pixels are the sole source of truth (canvas 2D/WebGL, MSE/blob video; NOT cross-origin iframes, which the engine captures as real DOM via Target.setAutoAttach flatten) → hardware-encoded video tile of that element's rect from the engine screencast, composited by node id. Tiles are applies to live streams and files alike. DRM → placeholder. Never record canvas draw calls via page JS (violates engine-first).
- **Scope note:** browser only. Terminal/IDE streams are a separate asciinema-style text stream (out of scope).

## Implementation notes (v1, `crates/domcast-stream`, 21 Dec): where the code differs and why
- **Late join sends the current state, not "latest KF + tail".** The hub keeps the stream's state (`VirtualDom`) and sends a keyframe of it at the head seq, plus `scr`/`can`/`ptr` events for what a keyframe can't hold. Join cost doesn't depend on how long ago the last engine keyframe was, and the result is exact: the e2e checks DOM equality.
- **Opening frame.** The client's first frame is `RESUME {lastSeq, have}`, which also carries `HAVE`. The server waits up to 1 s for it. `HAVE` (`0x11`) can also be sent later. A hash list is capped at 4096 entries in the player; there's no bloom filter yet.
- **gzip only when it pays.** JSON payloads of 512 B or more are gzipped; smaller ones are sent raw. Readers detect gzip by its `1f 8b` magic, so the frame header is unchanged.
- **No coalescing timer.** An `EVENTS` frame carries one engine emission. The engine already coalesces a state read into one `mut`, so a timer would only add latency.
- **Backpressure drops the backlog first.** A viewer over 4 MB queued, or whose oldest sendable frame is more than 2 s old, drops its backlog. Once its socket drains, it gets one keyframe of the then-current state, so it never gets a keyframe per frame while it's slow. Assets travel in their own lane, in chunks of 256 KB or less, and frames that don't need them can pass.
- **Late assets.** Bytes often arrive after the event that references them, for example an `<img>` inserted and then loaded. Such references are pending until the bytes arrive; then a fix-up `mut`/`css` event points them at `dcast://a/<hash>`. The file is built from the same published events (the `Tap` seam on `ArchiveSink`), so the tee equals the stream. This is checked event by event in the e2e.
- **Redaction uses the same rules as `patch`, applied per event.** `domcast_opt::LivePatch` remembers selector matches across events, the way `patch` pre-collects them over a file.
- **Sensitive inputs are masked by principle.** That means any `<input>` with `type=password`, or an `autocomplete` of `cc-*`, `current-password`, `new-password` or `one-time-code`. Both the `value` attribute and the live value are masked, in the stream and the tee. This is defence in depth on top of the engine's own masking.
- **Control frames.** `0x21 CONTROL_REQUEST`, `0x22 CONTROL_GRANT {holder, you}` (sent to everyone on change) and `0x23 CONTROL_RELEASE`. Controller changes are recorded as `mark` events named `control`. The "agent is paused" part isn't done: the CLI only prints the change to stderr.
- **Clock.** `t0` is the server wall time at timeline `t = 0`. It's taken as the earliest emit observed and sent in HELLO and every PING. `liveStats().latencyMs` is engine timestamp → applied in the viewer: the stream's own share. Glass-to-glass latency (page JS change → viewer DOM, same machine clock) is measured in the e2e. On localhost it was p50 59–66 ms and p95 77–82 ms. Through a 50 ms each-way delay proxy it was p50 109–120 ms and p95 126–133 ms. The stream's share was about 1–3 ms (about 52 ms with the delay), so most of the localhost figure is the engine's read cadence, not the stream.
- **Not done yet:** trimming the player's buffer (it keeps everything since it joined), a native viewer (`domcast play ws://` serves a local page with the live player instead), and long-distance tests (Daytona, which comes last).
- **Navigation, viewport and `domcast live`.** `0x24 NAV` and `0x25 VIEWPORT` come from the controller. The engine's new `set_viewport` applies the viewer's size and records a `vp` event. `domcast live` runs a headless browser that you drive from a tab.
- **First long-distance run (Daytona eu-central-fra-1 → Mac in India, RTT 155–178 ms, 22 Dec).**
  - **Steady state.** On a clock page, `liveStats` latency was p50 74 ms and p95 86 ms, about one-way network time.
  - **Navigating to image-heavy pages.** Wikipedia articles showed about 3.1 s while the new keyframe waited for its assets at about 125 KB/s. That comes from the "ASSET before the first event that references it" rule.
  - **Next fix.** Send frames without waiting for assets, re-resolve `dcast://a/` references when the bytes land, and order assets by what's in the viewport.
