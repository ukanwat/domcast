# domcast live streaming (experimental)

**Experimental, and not part of the v1 feature set** (24 Dec 2026: v1 is recording and replay). The
commands below refuse to start unless you add `--experimental` to the command or set `DOMCAST_EXPERIMENTAL=1`.

This is the design and its log, kept in the order it was built (21–23 Dec). The commands are
`domcast rec <url> --stream` and `domcast live` (CLI-AND-API.md §2.6).

**Known limits at v1:**
- A browser page may connect only from the stream's own host or an `--allow-origin` origin, and
  every viewer needs the token. Behind a proxy that gives each port its own host (a sandbox
  preview URL), `domcast live`'s viewer page is on a different host from its stream, so `live`
  needs `--allow-origin` with the viewer page's origin (see Transport).
- Live redaction can't reach back: a node that starts matching a selector rule after viewers saw
  it is redacted from then on, and a form value that could still become a text match is masked
  whole while it is typed (over-masking with broad patterns). The saved file gets the full
  redaction at stop.
- The live player keeps every event since it joined (no buffer trimming), so a very long session
  grows the viewer's memory.
- During takeover the agent driving the page isn't paused; the CLI prints the change to stderr.
- Browser-drawn UI that has no DOM isn't shown to viewers yet: date/time/color pickers,
  `<datalist>` suggestions, file choosers, the context menu, permission prompts, HTTP auth
  dialogs, and pickers inside out-of-process iframes.
- `domcast play ws://…` shows the stream in your browser, not in the native window.


Goal: watch a browser that runs anywhere (local, CI, a remote sandbox) live in the domcast player, at low latency and low bandwidth, over long distances, with no hosted relay. Same events as a `.dcast` file, so a saved stream is a normal recording.

## Transport
- WebSocket (RFC 6455), binary frames. Works through proxies and preview URLs, and from browsers, Node and Rust.
- Server side: the recorder hosts it (`domcast rec <url> --stream [addr:port] [--token T]`), as a `Tap` beside the file sink. `--stream` can be combined with `-o file.dcast`; the file is the same as without `--stream` (the stream observes the recording and never changes it).
- Client side: `domcast play ws://host:port/?t=T` (serves a local page with the live player and opens it in the browser), `<domcast-player src="ws://...">` with `player-live.min.js`, and `createLivePlayer(el, { src: "ws://..." })` from `@domcast/player/live`.
- Auth: a bearer token in the query string, `Sec-WebSocket-Protocol` or `Authorization: Bearer`, always required, on loopback too: without `--token` a random one (OS CSPRNG; no randomness = refuse to start) is printed in the viewer URL. The control scope has its own token (`--control-token`, different from the viewer token). A browser page may connect only from the stream's own host (its `Origin` host equals the `Host` it connected to; `play` and `live` serve their pages on other ports of that host) or from an origin given with `--allow-origin`, so a website the person has open can't watch even with a leaked token. Clients without `Origin` (CLI, Node, Rust) aren't browser pages.
- Behind a preview proxy: `domcast live` serves its viewer page on the stream port + 1. A proxy that gives each port its own host (`https://8787-<id>.preview.example` and `https://8788-<id>.preview.example`) puts the page and the stream on different hosts, so the stream refuses the page until its origin is allowed, and the page has to be told where the stream is: run `domcast live --host 0.0.0.0 --allow-origin https://8788-<id>.preview.example` and open `https://8788-<id>.preview.example/#t=<control token>&ws=wss://8787-<id>.preview.example/`. The same holds for `rec --stream` with a viewer page on another host.

## Framing
Every frame is `[u8 type][u32 seq LE][payload]`. Payload is gzip JSON (events/meta) or raw bytes (assets).
- `0x01 HELLO` (server→client): `{v:1, meta, serverTime, seqHead}`.
- `0x02 KF`: a keyframe event (same JSON as in `.dcast`).
- `0x03 EVENTS`: a batch `[[t, code, payload], ...]`, coalesced per frame (≤16–50 ms, adaptive).
- `0x04 ASSET`: `{hash, mime}` + bytes (`sub`: a font subset standing in for `hash`). Always sent before the first event that references `dcast://a/<hash>`. Deduped per connection.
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
- **Takeover (v1):** an authenticated controller role (token scope `control`) sends `0x20 INPUT` frames (pointer/key/wheel/text, `text {text, id, sel}` for text that went elsewhere than the page's selection, and `scroll {id, x, y}` for a native scroll of the replica without a wheel: a scrollbar drag, touch, autoscroll) that the server replays with CDP `Input.dispatch*`. There's a single controller with explicit `0x21 CONTROL_REQUEST/GRANT/RELEASE`, and the agent is paused/notified while a human holds control. Viewers are unlimited.
- **Video/canvas (v1, his 23:20 'tiles fine if no other way, best way possible, default works great'):** automatic per-element ladder, no flags needed. (1) `<video>`/`<audio>` with a fetchable src → pack the real media bytes + media state events, so the original plays in sync. (2) Only when pixels are the sole source of truth (canvas 2D/WebGL, MSE/blob video; NOT cross-origin iframes, which the engine captures as real DOM via Target.setAutoAttach flatten) → hardware-encoded video tile of that element's rect from the engine screencast, composited by node id. Tiles are applies to live streams and files alike. DRM → placeholder. Never record canvas draw calls via page JS (violates engine-first).
- **Scope note:** browser only. Terminal/IDE streams are a separate asciinema-style text stream (out of scope).

## Implementation notes (v1, `crates/domcast-stream`, 21 Dec): where the code differs and why
- **Late join sends the current state, not "latest KF + tail".** The hub keeps the stream's state (`VirtualDom`) and sends a keyframe of it at the head seq, plus `scr`/`can`/`ptr` events for what a keyframe can't hold. Join cost doesn't depend on how long ago the last engine keyframe was, and the result is exact: the e2e checks DOM equality.
- **Opening frame.** The client's first frame is `RESUME {lastSeq, have}`, which also carries `HAVE`. The server waits up to 1 s for it. `HAVE` (`0x11`) can also be sent later. A hash list is capped at 4096 entries in the player; there's no bloom filter yet.
- **gzip only when it pays.** JSON payloads of 512 B or more are gzipped; smaller ones are sent raw. Readers detect gzip by its `1f 8b` magic, so the frame header is unchanged.
- **No coalescing timer.** An `EVENTS` frame carries one engine emission. The engine already coalesces a state read into one `mut`, so a timer would only add latency.
- **Backpressure drops the backlog first.** A viewer over 4 MB queued, or whose oldest sendable frame is more than 2 s old, drops its backlog. Once its socket drains, it gets one keyframe of the then-current state, so it never gets a keyframe per frame while it's slow. Assets travel in their own lane, in chunks of 256 KB or less, and frames that don't need them can pass.
- **Late assets.** Bytes often arrive after the event that references them, for example an `<img>` inserted and then loaded. Such references are pending until the bytes arrive; then a fix-up `mut`/`css` event points them at `dcast://a/<hash>`. The file packs the same engine events at stop, with every byte known; both end in the same state (checked in the e2e).
- **Redaction: the same rules and code as `patch`, over the same events; only the moment differs.** A text rule rewrites every string of an event (one visitor over the JSON) and the bytes of every text asset; `patch --verify-no-pii` scans the same. The file is redacted at stop, when the whole recording is known: a field that ever matched is rewritten at every moment, a node that only matches later is redacted from the start. The stream is redacted as each event is sent (`domcast_opt::LivePatch`), so it can't reach back; two rules make that safe. A form value that contains a match *or could still become one* (some suffix is the start of a match) is masked whole, so no prefix of a secret being typed is sent; this over-masks with broad patterns (`\d{4,}` masks any value ending in a digit while it is typed) and never leaks. A node that starts matching a selector after viewers saw it is redacted from then on: what was on screen before the rule applied was shown. Text typed into `contenteditable` is page text, judged per string as it is sent. An element that mirrors a form value (set to what a masked value holds, or a start of it) is redacted from then on; when the page's change is read before the input's, the first key it copied was already sent. A mirror of text no form value holds is only known once it matches: its earlier keys were shown (the file and its journal differ here; run `patch` with the rule on a recording made by `repair`).
- **Sensitive inputs are masked in one place, the engine.** That means any `<input>` with `type=password`, or an `autocomplete` of `cc-*`, `current-password`, `new-password` or `one-time-code`: the `value` attribute and the live value, for files and streams alike. The publisher has no second copy.
- **Nothing unredacted reaches disk.** The CLI writes the file once redacted, and a launched browser runs with an off-the-record profile (`--incognito`). While it records, `rec -o` keeps a journal (`<out>.dcast.journal`) of the events as the stream publishes them, already redacted with the live rules, so a SIGKILLed recorder leaves only redacted data, which `domcast repair` turns into a file (tested in `privacy.rs` and `journal.rs`).
- **Control frames.** `0x21 CONTROL_REQUEST`, `0x22 CONTROL_GRANT {holder, you}` (sent to everyone on change) and `0x23 CONTROL_RELEASE`. Controller changes are recorded as `mark` events named `control`. The "agent is paused" part isn't done: the CLI only prints the change to stderr.
- **Clock.** `t0` is the server wall time at timeline `t = 0`. It's taken as the earliest emit observed and sent in HELLO and every PING. `liveStats().latencyMs` is engine timestamp → applied in the viewer: the stream's own share. Glass-to-glass latency (page JS change → viewer DOM, same machine clock) is measured in the e2e. On localhost it was p50 59–66 ms and p95 77–82 ms. Through a 50 ms each-way delay proxy it was p50 109–120 ms and p95 126–133 ms. The stream's share was about 1–3 ms (about 52 ms with the delay), so most of the localhost figure is the engine's read cadence, not the stream.
- **Not done yet:** trimming the player's buffer (it keeps everything since it joined) and a native viewer (`domcast play ws://` serves a local page with the live player instead). Long-distance tests followed (below).
- **Navigation, viewport and `domcast live`.** `0x24 NAV` and `0x25 VIEWPORT` come from the controller. The engine's new `set_viewport` applies the viewer's size and records a `vp` event. `domcast live` runs a headless browser that you drive from a tab.
- **First long-distance run (Daytona eu-central-fra-1 → Mac in India, RTT 155–178 ms, 22 Dec).**
  - **Steady state.** On a clock page, `liveStats` latency was p50 74 ms and p95 86 ms, about one-way network time.
  - **Navigating to image-heavy pages.** Wikipedia articles showed about 3.1 s while the new keyframe waited for its assets at about 125 KB/s. That comes from the "ASSET before the first event that references it" rule.
  - **Next fix.** Send frames without waiting for assets, re-resolve `dcast://a/` references when the bytes land, and order assets by what's in the viewport.

## Local-first replica: rules and invariants (22 Dec)

The viewer holds a real DOM replica of the page. The remote page is the only source of truth for page state. The replica may show two things the remote has not confirmed yet: effects that change no page state (Tier A), and predictions of state under one reconciliation rule (Tier B). Both are built.

### Tier A: local effects that change no page state
These need no reconciliation, because the remote page never has to agree with them:
- **The OS cursor.** In live mode the replica takes the viewer's real pointer (renderer option `localPointer`, which only the live module sets; files replay the recorded hover/active states as before). The cursor is the viewer's own, always visible. Its shape comes from the replica's computed `cursor` style, because the browser engine applies the page's CSS natively.
- **`:hover` and `:active`.** These come natively from the local pointer. In `localPointer` mode the renderer doesn't apply the recorded hover/active sets. Live streams never rewrite pseudo-classes. `:focus` stays the remote's: page JS moves focus, so focus is page state.
- **The selection highlight.** Drag-selecting in the replica is native. The same press, moves and release also go to the page, which keeps its own selection.
- **Everything else is the page's.** Each default action that would change the replica's state is cancelled there and sent to the page instead: click/auxclick/dblclick/contextmenu activation, focus on editable elements, drag and drop, form submit, beforeinput, keys and wheel. Only the page's state stream changes the replica.

**Never queue stale work.**
- *Client.* Pointer moves and wheel deltas are coalesced to one input per animation frame: the latest position, and the summed delta (scroll distance is never lost). Presses, keys and text are never dropped or reordered, and pending moves and wheel are flushed before them.
- *Engine (general option `RecordOpts.read_pacing`).* Since the dirty-subtree reads from feat/rust-cdp-cli, a read starts at the host's tick whenever something is dirty. Reads are cheap subtree reads; full reads are spaced to 20× their cost. `ReadPacing::INTERACTIVE` (used by `domcast live`; `rec` records the same whatever its stream flags) ticks every 4 ms; files keep `RELAXED` (50 ms). An input that arrives during a read is read right after it, and intermediate states are skipped, which state capture makes exact.
- *Stream.* A slow viewer gets one fresh keyframe instead of its backlog. That's unchanged.

**Pages appear at once.**
- Frames never wait for assets. A write that uses an asset still on the way (an attribute, a stylesheet's `url()`, a stylesheet's text) is indexed by the asset's hash in the renderer and done again when the asset lands, before the next paint. It's the same content-addressed ref, so there are no wire events and no fix-ups, and the cost is proportional to the writes waiting, not to the document.
- After each frame that references missing assets, the viewer sends `0x12 WANT {want}` in this order: fonts first (they reflow text), then assets of elements in its viewport from top to bottom, then other stylesheet assets. The server moves those to the front of that viewer's asset lane. Frames and asset chunks alternate on the socket, so neither starves the other.

**Refresh keyframes arrive as diffs.** The engine's periodic keyframe of the document viewers already show reaches them as the events that turn the current state into it. The hub checks that those events reproduce the keyframe exactly; if they don't, it sends the keyframe. So the replica is updated in place, and local hover, selection and scroll survive. Joining viewers still get a keyframe, and the file keeps the engine's keyframes.

### Tier B: local prediction of state

**1. What is predicted, and why each is safe.** Only what the browser engine decides on its own, without page JS, plus typing, which is predicted but always reconciled:
| Interaction | Predicted effect | Why it is safe |
|---|---|---|
| Wheel, and any native scroll of the replica (scrollbar drag, touch, autoscroll) | nothing is computed: the replica's scroller scrolls natively (the OS's deltas, momentum, overscroll) and is *held*: no frame moves it until the page has acked every input aimed at it and the local scroll has ended (`scrollend`). Then it takes the page's offset. A wheel goes to the page as a wheel; a native scroll without one goes as `scroll {id, x, y}`, set in the isolated world | scrolling is the compositor's job; page JS can only react to it after the fact or set it (the page's offset then wins at the release) |
| Typing a printable char / committed IME text / paste | `value' = value[..selStart] + text + value[selEnd..]`, caret after it, in the focused `<input>`/`<textarea>` | the engine's default action; page JS can veto it (`preventDefault`, masks), and the next acked frame then shows the remote value |
| Backspace / Delete (no modifiers) | delete the selection or one grapheme before/after the caret | same as typing |
| Not predicted | clicks, Enter, Tab, shortcuts, `<select>`, checkboxes, `contenteditable`, drag | their effect depends on page JS or on layout the engine computes differently per page; they stay remote (≈ RTT + read) |
Tier A's local effects stay as they are.

**2. The reconciliation rule (mosh/SSP).**
- *Seq.* Every input frame carries a monotonic seq per connection (already on the wire in Tier A: `INPUT {s, in}`).
- *Ack.* Every state read sits wholly before or wholly after each input:
  - The server dispatches input with reads paused (`set_reads_paused`, after any in-flight read finishes). Everything queued is dispatched as one batch.
  - For input whose effect is predicted (keys that type or delete, text, wheel), the server then waits for the page to react: its next frame, the tasks it queued (frameworks schedule re-renders as tasks), and the frame that paints them. That's about 33 ms, capped at 150 ms.
  - Then it resumes reads. The batch's last seq is acked by the first read that begins afterwards (`ReadStats::started` names reads, and `on_read_result` brackets each read's events).
  - That read's events go out as one `EVENTS` frame, preceded by `ACK {s, seq}` naming it, so the viewer applies the state and the ack together. A read that changed nothing gets `ACK {s, seq: null}`, applied at once.
  - Inputs that are rejected (from a viewer that doesn't hold control) are acked too.
- *Ops.* A prediction is `(seq, op)`, where `op` is a pure, total function on page state. It names its target by `(epoch, node id)` and is a no-op when the target is missing or isn't editable or scrollable.
  - An edit is the splice between the value before and after the replica's own native edit. It is anchored by the number of characters after it, so typing at the end stays at the end whatever the base value is.
  - A scroll holds its scroller (see the table): while held, neither the renderer nor the live module sets its offset. Input listeners are on every document of the replica (each frame's too), so a wheel over an embedded frame is sent and holds the scroller it chains to.
- *Rule.* On every state frame F with ack A, the pending list drops every prediction with seq ≤ A, and the replica is set to `F.state ⊕ op_{s1} ⊕ op_{s2} ⊕ …` for the remaining seqs in order. Predicted properties are always recomputed from the remote value, never from the previous replica. The live module keeps the last remote value of every predicted property (input value and selection, scroll offsets) from the events it applies, so "set to remote, then re-apply" touches only those properties.
- *Convergence.* When input stops at seq N, the server processes N within one dispatch. The next read starts after that and carries ack ≥ N, and a read happens at least once per heartbeat (1 s), even on a static page. Then the pending list is empty and replica = F.state exactly. Between inputs the replica is always "remote state plus my unconfirmed inputs". There's no accumulated drift, because predictions never compound on earlier predictions, only on remote state. Each property is either the remote value or a pure function of it.

**Why reads pause.** Without the pause, a read can run between an input's dispatch and its ack. That read already shows the typed character while the op is still pending, so re-applying the op shows it twice. We measured exactly this on Wikipedia and on the test page ("aa1b", "loccal") before the pause existed. With the pause, the remote base for any pending op never already contains that op's effect.

**Editing focus follows the page.** Focus is page state. Once nothing is pending and the page's focused element changed, the replica focuses the same element if typing there is predicted; otherwise it moves focus to the offscreen keyboard. If that element hasn't arrived yet in the replica, it retries on the next frame. This covers pages that swap in a new input on focus (Wikipedia's search, GitHub's search dialog).

**3. Edge cases, all covered by the same rule:**
- **Page JS cancels a key or rewrites typed text** (masks, maxlength in JS, uppercase). The prediction shows the default effect until its ack. The acked frame carries the page's value, and since the op is dropped, the replica shows the remote value. The cost is at most one RTT of a wrong character, never a permanent one.
- **Scroll anchoring and smooth scroll.** The remote applies anchoring and layout shifts, and the acked frame's offset wins. Wheel on the remote must be instant, so the live browser runs with smooth scrolling off; otherwise an ack could arrive mid-animation, and the replica would show the partial offset until the next frame. Programmatic `scroll-behavior: smooth` is page state and streams as it happens.
- **Remote navigation mid-prediction.** The new document arrives as a keyframe with a new epoch. Every pending op targets the old epoch, so it's a no-op and is dropped at the next ack.
- **Two viewers.** Only the controller sends input, so only the controller predicts. The others render remote state, plus their own Tier A local effects.
- **Takeover handoff.** The server acks every received seq, applied or rejected. When control moves, the old controller's late inputs are rejected and acked, so its predictions drop. The new controller starts with an empty pending list.
- **Packet loss and reconnect.** TCP turns loss into delay, and pending ops just wait for their ack. Seqs belong to a connection. On reconnect the pending list is cleared, because inputs on the dead connection may or may not have run, and the resumed state is the truth.
- **IME composition.** The composition string is shown in the viewer's own input overlay at the caret; it isn't page state. Only the committed text (`compositionend`) becomes an input and a typing prediction.
- **Text no key typed** (emoji picker, input method, an accent or a suggestion chosen, paste, drop, autofill). The replica's own edit is the input: `text {text}` when it went in at the caret, else `text {text, id, sel}`: the field and the characters `sel[0]..sel[1]` it replaced, which the server focuses and selects first (empty text deletes them). A key's edit is not sent again: it is the one whose text is that key's, before the key is up. Text dropped on `contenteditable` is a press there and the text (`live-input`).
- **Selection across nodes.** This is local and native (Tier A), and not predicted page state. When remote diffs remove selected nodes, the browser adjusts the replica's selection natively. Copy uses the replica's selection (the same text), which is a clipboard parity item.
- **Hover on elements that JS hides or moves.** This is native in the replica. When the remote moves or hides the element, the replica's DOM changes with it, and the engine recomputes `:hover` for the stationary pointer, exactly as in a local page.

**4. Tests (one per invariant and edge case; jsdom plus real Chrome):**
- *Convergence (property test).* Random op sequences, with random remote veto, random ack timing and random frame interleaving: once input stops, the replica's predicted properties equal remote state.
- *No compounding.* Two pending inserts, then a frame that acks the first: the replica equals remote plus the second only.
- *Veto.* The page `preventDefault`s every keydown: the predicted char shows, then disappears at ack.
- *Mask.* The page uppercases input: the replica ends uppercase.
- *Anchoring.* Content is inserted above the viewport during a wheel: the final offset equals the remote's.
- *Nav mid-prediction.* Type, navigate, then ack: no op touches the new document.
- *Two viewers.* The viewer without control never predicts.
- *Handoff.* Inputs that land after the release are acked as rejected, and the predictions drop.
- *Reconnect.* The pending list is empty after resume, and the replica equals the resumed state.
- *IME.* Composition doesn't change the replica's value; the committed text is predicted once.
- *Selection.* Selected nodes are removed by a remote diff, with no exception and a native selection fallback.
- *Hover.* An element under the stationary pointer is moved away remotely, and `:hover` is cleared in the replica.

### Measured on the real link (Daytona eu-central-fra-1 → headless Chrome on a Mac in India, RTT ≈ 155 ms, 22 Dec)

Harness: a headless Chrome on the Mac drives the viewer tab with CDP `Input.*` (no synthetic OS input). The time is from the input to the effect being visible in the replica, checked every animation frame.
- **Before** = feat/stream merged with feat/rust-cdp-cli.
- **A** = Tier A only.
- **A+B** = final build.

Hover, menu, typing, backspace and scroll use 15 reps; navigation uses 8, with 12 fresh 145 KB images per page.

| ms, p50 / p95 | before | A | A+B |
|---|---|---|---|
| CSS `:hover` | never shown (15/15 fail) | 9.8 / 15 | 0.3 / 15.9 |
| JS menu (mouseenter) | 231 / 250 | 169 / 196 | 181 / 797 |
| typing echo | 217 / 249 | 164 / 169 | 0.5 / 13.9 |
| Backspace in a search box | 216 / 248 | 166 / 367 | 0.6 / 15.9 |
| wheel scroll (document) | 237 / 294 | 187 / 486 | 3.0 / 34 |
| wheel scroll (nested scroller) | – | – | 2.6 / 15 |
| click → new page, first paint | 1579 / 2575 | 1714 / 4156 | 391 / 1259 |
| click → new page, all visible images | 1579 / 2575 | 7785 / 16189 | 3145 / 14197 |

**After the merge with dirty-subtree reads** (same harness, 15 reps):
- hover 0.3 / 4.7 ms;
- menu 172 / 366 ms (read stage 4.6 ms);
- typing echo 7.6 / 17 ms (min 0.4; the p50 is the harness's frame polling);
- Backspace 13.9 / 17 ms (min 0.5);
- scroll 2.9 / 35 ms; nested scroller 3.8 / 18 ms;
- first paint 559 / 1705 ms (8 reps);
- visible images 6.7 / 14.5 s (8 reps);
- corrections: 12 of 47 edits (all on the mask, veto and phone inputs), 0 of 30 scrolls.

**Stages for the A+B build** (p50, ms):
- *JS menu:* input up 77, CDP dispatch 2.3, read 7.6, frame down 80, apply 0.1, paint 8.
- *Typing:* the remote confirmation arrives in about 2×one-way + 36 ms (read stage 36 ms, including the 33 ms reaction wait). The echo itself is local.

**How Tier A got to "RTT + read"** (measured before the engine got dirty-subtree reads):
- *Engine read cadence.* The read stage was 55–240 ms on a debug build and about 80 ms on a release build with `RELAXED` pacing (30 ms coalesce, 50 ms minimum gap, 50 ms host tick). It's 7–10 ms with `INTERACTIVE`. A state read of the test page costs 5–15 ms, so a gap of 1× the last read's cost keeps reads under half the page's time.

**Prediction corrections** (an ack whose page value differs from what the viewer showed; every final value equals the page's):
| page | edits | checked | corrected | why |
|---|---|---|---|---|
| Wikipedia search (Main Page) | 20 | 8 | 0 | – |
| GitHub search | 12 | 12 | 6 | the page dropped the keys typed while its search dialog was opening; the prediction was rolled back to the page's value |
| React controlled input with a phone formatter | 10 | 10 | 6 | every digit that reformats |
| uppercase mask (`input` handler) | 11 | 11 | 11 | every lowercase key, visible for about one RTT |
| digit veto (`keydown` preventDefault) | 6 | 6 | 5 | the vetoed digits and the keys typed on top of them before their ack |
| wheel scroll (test page) | 30 | 30 | 0 | – |

**Open:**
- Visible images after navigation have a long tail: the first reps took 5–12 s, the later ones 1.4–2.9 s. Asset bursts themselves arrive at about 1.2 MB/s, with 384 KB in flight. The tail isn't root-caused yet.
- The menu's p95 (797 ms) comes from sporadic frame delays on the link ("down" p95 708).

### Pacing and visible-first pages (22 Dec, second pass)

**Pacing.** Run B's "slow everything" came from a slow stretch of the link (50–120 KB/s) and a fixed 384 KB asset window. Up to ~220 KB of image bytes sat in flight ahead of every frame and ack.
- **The rule now.** The viewer acknowledges every byte it receives (`GOT {n}`), and the server paces bulk bytes (asset pieces and pieces of large frames) to at most `max(16 KB, 2 × delivery rate × base RTT)` in flight.
- **The estimates.**
  - The *delivery rate* is measured from the acks over at least one round trip. It rises at once, falls halfway on each lower sample while bulk is waiting, and is never lowered by an idle viewer.
  - The *base RTT* comes only from writes that had nothing in flight ahead of them. Anything else includes the queue the pacer allowed, which inflates the cap and the queue further.
  - Bulk pieces are about 20 ms of link (4–64 KB).
- **What it never holds.** Control messages and frames of 16 KB or less are never held. Larger frames go in `FRAME_PART` pieces and are reassembled by seq. State order is unchanged.
- **Simulated** (`pace` unit tests, 160 ms RTT): a small frame waits at most 240 ms at 100 KB/s, 181 ms at 1 MB/s and 166 ms at 10 MB/s, and the rate estimate converges to the link.
- **Measured** through a local link model (token bucket plus 80 ms each way), with 40 fresh images streaming while a JS menu is hovered 12 times. Menu reaction in ms, before → after:
  - 100 KB/s: 11 of 12 lost (>15 s) → p50 449, max 555, 0 lost; all images in 58.6 s, which is the link's full rate.
  - 1 MB/s: 12 of 12 lost → p50 193, max 437; all images in 19.4 s.
  - 10 MB/s: p50 184 with 1 lost → p50 244, max 303, 0 lost.

**Visible first (removed 23 Dec).** A new document's keyframe used to be split: a small keyframe (skeleton, `<head>`, body content up to 64 KB), then `mut` adds with the rest. The viewer painted the first part on its own, which is a state the page never painted. On GitHub the replica showed about 100 characters of a 10,000-character page for ~30 ms (the "body text drops to 105" flash).
- A keyframe is now always one frame. A large one goes in paced `FRAME_PART` pieces and is applied once whole. Joining viewers get the current state the same way.
- **Tested:** `a_large_keyframe_is_one_frame_never_a_partial_state` (hub).
- **Measured:** GitHub through the Daytona preview, 3 navigations per build. Old build: 3 of 3 showed ~100 characters for ~30 ms. New build: none.

### Paint holding and the first-paint gate (23 Dec)
- **Paint holding.** The player builds a new document (any keyframe rebuild, files and live alike) in a second, hidden iframe. It replaces the shown one when that document's gate opens. The old page stays on screen and takes input meanwhile, and `loading()` stays true. The stage never shows the viewer's background between pages.
- **The gate holds only for the closure the page's first paint used:**
  - stylesheet texts still on the way;
  - fonts whose bytes are on the way, of a family, weight, style and `unicode-range` used by text in the viewport.
  - A face no visible text uses swaps in later, as in a browser. A new document's frames are no longer held per frame for every font referenced.
- **Server.** A new document sets aside the old one's part-sent asset. A `WANT` whose first asset is a stylesheet or font sets aside a part-sent image or video.
- **A new document supersedes the old one's delivery (23 Dec, fix/live-navdelivery).**
  - A new document's keyframe is always a `KF` frame of its own, also when it comes in a state read (it used to ride inside the read's `EVENTS` frame, so the viewer took it for the shown document and held it for every stylesheet and every font they reference: arrived→applied p90 2.2 s).
  - Queued for the viewer when it is: the old document's state frames not yet sent are dropped, a part-sent one too (the viewer drops its pieces). Acks, `MISSING` and `END` stay.
  - The old document's bulk (images, media, pixel-tile frames: all assets) stops when its load commits (the `nav`) and at the latest at the new keyframe; a part-sent asset is set aside and resumes only if asked for again or used by the new document. Once the new keyframe exists, a `WANT` for an asset only dead documents used sends nothing.
  - A `WANT` moves assets to the front of their class (stylesheets, fonts, the rest): a viewer that asks for an image first still gets the fonts of its first paint first. The viewer asks for the fonts of visible text right after the stylesheet texts.
  - Backpressure never discards a part-sent frame, and frames waiting behind one are not counted as stale: on a link slower than a keyframe per 2 s, the reset used to cut each keyframe off and queue a fresh one of the same size, forever (stripe.com after a page with a video: 12 s with no frame).

### Stylesheet text as assets (22 Dec, third pass)

The first frame of a page was mostly CSS: YouTube 836 of 890 KB gzip, GitHub 546 of 610 KB, Wikipedia 102 of 184 KB. Stylesheet text is now a `text/css` asset referenced by hash (SCHEMA.md §3.1), in files and streams alike.
- **The hub** sends events with their stylesheet text as references (the same hashes a file of the session has) and keeps its state inline. Viewers cache assets by hash and announce them with `HAVE`, so CSS already seen costs nothing on later pages and sessions.
- **Stylesheets are render-blocking, as in a browser.** A stylesheet text goes first among a viewer's bulk bytes, after earlier stylesheets. A part-sent image or font is set aside and resumes where it stopped. The viewer shows a new document once the stylesheet texts it uses are here; until then the previous page stays on screen (paint holding, below). There is no time limit: on one ordered socket they always arrive, and after a reconnect `HAVE`/`WANT` asks again. `WANT` lists stylesheet texts first, then the other missing assets in document order.
- **Tested:**
  - `stylesheet_text_is_sent_as_an_asset_ahead_of_images` (hub).
  - The player's `live-style-gate` test: 400 KB of CSS at 100 KB/s takes 4.3 s, and no animation frame shows the page unstyled.
  - `sheet-text` tests: a file replays identically whether its text is inline or assets; a late text is applied when it lands; a newer write cancels the wait for an older one.

### Encoded assets, pacing from the first byte, and missing assets (22 Dec, fourth pass)

- **Text-like assets are gzip-encoded** on the wire and in files (SCHEMA.md "Asset encoding"), at the default level. YouTube's stylesheet text, about 3.8 MB raw, travels as 401 KB (668 KB at the fast level). The tap encodes it before taking the hub's lock, so a large stylesheet never stalls the viewers' frames.
- **An asset is sent once.** `WANT {want, n}` carries `n`, the bytes the viewer had received on the connection. The hub does not resend an asset whose last piece was written past `n`: it is on its way, not lost. One written before `n` that the viewer still asks for is sent again, since a WANT is authoritative. The viewer does not ask for an asset whose pieces are here and not yet handled (queued behind a decode). Before this, YouTube's first navigation was 2.19 MB on the wire, 970 KB of it repeats; now it is 908 KB (CSS 492 KB, fonts 292 KB, keyframe 100 KB).
- **The address bar shows the user's intent until it commits.** `NAV_RESULT {s, ok, newDoc, from, url}`: `from` is the seq published before the navigation ran. The typed URL stays, loading, until a commit after `from`. For a document navigation that commit is a new document. For a same-document navigation, or an SPA history entry, it is the `nav` event that reaches its URL. The old page's own pushStates meanwhile, and commits published before the navigation ran, never end it. Keyframes after a pushState carry its URL (the engine holds it until the next document), so a refresh keyframe never takes the bar back.
- **Pacing never waits for a measurement.**
  - The cap starts at 16 KB and grows by every byte acknowledged while bulk was held (it doubles per round trip). Slow start ends when a write's round trip shows a queue building, or when the delivery rate stops following the cap. Then the cap holds at `2 × rate × RTT`.
  - The round trip comes from writes with nothing in flight ahead of them. When there is none, or the last is over 10 s old, bulk waits once for the bytes in flight to drain (as BBR's ProbeRTT). PING/PONG samples count too.
  - Before this, a viewer that joined into continuous bulk never got an RTT sample and stayed at 16 KB per round trip (about 94 KB/s), whatever the link.
  - Simulated, joining mid-burst: ≥80% of the link within log2(BDP / 16 KB) + 3 round trips (10 MB/s: 700 ms at 90 ms RTT, 1.4 s at 160 ms). Small frames wait at most 1.5 RTT plus one piece.
- **A ref the server cannot back is never waited for.** The hub sends `0x14 MISSING {missing}` right after the frame that references it, and for a `WANT` of it. The viewer stops waiting at once, as a browser does on a load error, so a stylesheet whose text is missing is an absent sheet. Tested on both ends (`a_ref_without_its_asset_is_sent_as_missing`, and the player's `live-style-gate`).


### Player: file-format support (core) and live-only parts

For the core/optional split at merge. `player.min.js` was 14,967 B gzip on this branch; at v1 (`bb841f8`) it is 16,216 B of the 16,384 B gate, with `media.min.js` 4,919 B and `player-live.min.js` 27,960 B.

**Core** (`renderer.ts`, `decode.ts`, `sanitize.ts`; every file needs these):
- Stylesheet text as `text/css` assets: `cssOf`, `setSheetText`, and `<style>` text children (`styleTexts`, `styleOfText`, mut add/txt/rem).
- Per-asset `enc` decoding (`decodeAssetBytes`).
- Scrollbars as recorded on every scroller (`barsCss`, `barsInto` for shadow trees).
- The first-paint gate (`gate()`): explicit font loads, then wait for them to settle. Files settle at once.

**Live-only** (`live.ts`, `live-assets.ts`, in `player-live.min.js`):
- `LateAssets`: indexing writes that use assets still on the way, swapping rules when they land, `holds()` for pending stylesheet texts and fonts, and `MISSING`.
- Prediction, `WANT`, pacing acks.

The renderer reaches these through one optional hook, `AssetTracker`: `track`, `miss`, `edited`, `key`, `reset` and `holds`. Without a tracker each write runs once.
- What is left in the renderer for it is the call sites: `track()`, `ruleCss()`, and the attribute-key branch in `setAttr`, about 0.3 KB raw.
- These could move behind the hook entirely if the split needs the bytes.

### Browser-drawn UI (23 Dec, fix/live-accept)

Some of what a user sees is drawn by the browser, not the page: it is never in the DOM, so the replica cannot show it from state. The viewer draws it locally and sends the result back as input.

- **`<select>` pickers (done).** A single-choice select (not `multiple`, `size` ≤ 1) opens the viewer's own native picker on the replica's real `<select>`; the press does not go to the page (its picker would be invisible and hold the keys). The choice is a predicted op `{k: "choice", id, i, v, label}` (ChoiceOp, reconciled like edits against the page's `selectedIndex`). The server checks that the page's option `i` has the same value and label and can be chosen; then it focuses the select and presses Alt+Down, the arrows (which skip disabled options and disabled groups) and Enter, so the page gets one trusted `input` and `change`, as from a click in its picker. A stale list sends nothing and the prediction rolls back at the ack. List boxes are page content: plain clicks.
- **JS dialogs (done).** `alert`/`confirm`/`prompt`/`beforeunload` block the page's main thread: no Runtime or DOM command is answered while one is open. The transport sees `Page.javascriptDialogOpening`/`Closed` on its own receiver, ahead of the event loop; the engine starts no state read while a dialog is open (state, not a timer), drops one it was waiting on when the dialog opened (the page would answer it only after the close, and the tick that reports the dialog would wait on it), and records it as `dialog` marks (`{type, message, default}` when it opens, `{closed, accept, text}` when it closes). Live, the server sends `DIALOG {dialog}` (0x29) on change and on join; viewers draw a modal and the controller's answer `{k: "dialog", accept, text?}` goes out at once as `Page.handleJavaScriptDialog`, never behind the dispatch queue (the input that opened the dialog does not return until it is answered). The recorder never answers dialogs itself (`RecordOpts::answer_dialogs`, off): whoever drives the page answers, exactly as without domcast, and `rec` with an unanswered dialog still stops on time (its final read is skipped; the last state read stands).
- **Known gaps (not yet drawn locally):** `<input type=date|time|datetime-local|month|week|color>` pickers, `<datalist>` suggestions, file choosers (`Page.fileChooserOpened` → `DOM.setFileInputFiles`), the context menu, permission prompts, HTTP auth dialogs, and pickers in out-of-process iframes (their nodes are on child sessions; a choice there sends nothing and rolls back).

### Capture of a new document and pacing at join (23 Dec, fix/live-capture)
- **A new document is read from its first paint.** A full read of a new document starts only once the browser painted it; before that its result was discarded (it could only show a state the page never painted), and it delayed the read that counts by its whole cost while slowing the page's load (MDN: two discarded reads of 820 and 400 ms ahead of the keyframe's). A read that also started before the paint and ended after it became the keyframe: 3-5 of 17 keyframes per round on bbc919d showed a pre-paint state; now none.
- **A read is never thrown away for sheets.** A painted document's read that waits only for the texts of sheets being read for the first time is held, and becomes the keyframe (atomic, at the read's time) the moment they are in. A loading page keeps adding sheets, and each new read found more (MDN: three reads in a row).
- **A dead document's reads are abandoned.** Once a top-level commit replaced the document the tick's command chain reads, its reads are dropped, in flight or queued (their answers are ignored; effects such as the screencast still go), so the new document's read never waits on them (devto: one old-document command unanswered for 742 ms during the swap).
- **A read's independent commands are pipelined**: the state read's (scrollbar, metrics, snapshot, structure), a child frame's, the expansions and pushes of deep subtrees, a subtree read's. The page answers them in one turn instead of one round trip each, each behind the page's own tasks (YouTube: dozens of sequential `DOM.requestChildNodes`, 2.5 s). Answers are still handled in order, each with its follow-ups first.
- **Pacing at join (BBR startup).** The cap is 2.885 x rate x round trip until the rate stops growing (25% in two rounds), then 1.25 x. With the former fixed 2 x, on this path's loaded round trip (about twice the bare one) each round delivered about what the last did: a new viewer stayed at 9-90 KB/s for seconds. The steady 1.25 x (was 2 x) bounds the bulk in flight a new keyframe waits behind.
- **Measured** (Mac to FRA, 20 navigations per round, interleaved; stage median / p90 ms; bbc919d 5 rounds, this branch 4): remote paint -> captured 224/1130 -> 158/536; remote paint -> published 430/1794 -> 314/1292. The first navigation of a new connection (Wikipedia keyframe): published -> arrived 1018, 1066, 3031, 8834, 430 ms (5 rounds) -> 246, 715, 270, 934 ms (4 rounds). Bulk in flight when a new keyframe is queued: p90 57 KB before, 70 KB with the final pacer (2 rounds; 220 KB in the 2 rounds with an ack-aggregation term in the cap, which was dropped). The link's own variance dominates the later stages.
- Diagnostics: `DOMCAST_STREAM_LOG=1` (or `DOMCAST_ENGINE_TRACE=1`) also logs the engine's read milestones (`commit`, `painted`, `frb`/`fr` read begin/end, `sheetsready`, `abandon`), CDP commands over 10 ms, engine time and lock waits per answer, event bursts and the tap's publish time.

### From applied to shown: fonts and child frames (23 Dec, fix/live-shown)
- **The first paint waits once, not twice.** The gate used to look for the fonts of visible text only after the last stylesheet was in, so their request started a round trip later. It now looks on every pass and asks (`WANT`) while stylesheets are still coming. Under a partial stylesheet that is a guess, made again as each one lands; stylesheets still go first.
- **Platform fonts go as subsets first.** The state (and the file) always references the whole font file, 300 KB to 2 MB. A viewer without it gets a subset in its place: `ASSET` with `sub: <version>` and the whole file's hash. Sandbox fonts, gzip: Liberation Sans 207 -> 32 KB, Inter 223 -> 70 KB.
  - *Same drawing.* The subset keeps every layout table, metric and glyph id (`domcast_opt::subset_font`), and every glyph the page's text can need: all characters of the state and its stylesheets (escapes in `content` too), their upper and lower case, their composed and decomposed forms, what counter styles, `text-transform` and right-to-left mirroring write, and a fixed set (ASCII, Latin-1, punctuation, list and disclosure markers).
  - *Layout features.* Unless the document's CSS asks for some (`font-feature-settings` or `font-variant` with a value that is not "none", `small-caps`, MathML), a subset has the glyphs of those browsers apply unasked: HarfBuzz's own list, and `tnum`, which Chrome's stylesheet asks for in list markers. Once a document asks, larger subsets follow with every feature, by the same notice as for new characters. The live base subset, gzip: Hiragino 309 to 61 KB, STIX Two 57 to 33, Inter 49 to 42. Apple's ligatures (`morx`) are reached only from glyphs that can meet: Menlo 72 to 49 KB.
  - *New text.* A subset grows with what documents need. When the document shown may draw characters a viewer's subset lacks, a notice (`0x0A FONT {hash, sub, lacks}`, about 100 bytes) goes ahead of the frame that brings them, and the larger subset follows with the fonts. No page waits behind font bytes on the link: the viewer waits for the larger subset only if text on screen in that font uses one of those characters (a new document's gate), or if a change of the page shown brings one. (Sending the larger subsets ahead of the frame held a 27 KB keyframe back by 4.5 s on Excalidraw.)
  - *The whole file* goes when nothing else waits. Only that is cached and announced (`HAVE`), so later pages and sessions need no font bytes.
  - *In the replica* the newer face is loaded beside the old one, then the old rule goes: no frame shows text in another font (`live-font-subset`: widths on every frame, and pixels against the whole file).
  - *Typed text.* A character past Latin-1 that the page has not shown yet is painted at once when the face the page draws it with is here and has it (a subset or the whole file, a platform or a web font): the first family of the font list that has it, for the text's own weight and style, every family before it being here whole without it or known to be nowhere. What a family has is asked of the browser (the character drawn in that family over a blank font), not read from the file. Else (a subset or a system fallback that has never drawn it; emoji) which font draws it is known only once the page has: it takes its place in the input (value, caret) under the blank font until the page's own frame (with its notice and the larger subset) or a larger subset is here, about a round trip. The text around it stays painted, and the next time the character is typed it shows at once (`live-typing`). An input method's text is the viewer's own input UI while composed; it stays painted through its commit in the first case, and in the second its whole word goes and comes back in one step each.
- **Child frames are read side by side.** A read sends every child frame's commands at once (each answers in its own process) and handles the answers in order, so ids and the one atomic frame are as before; it costs its slowest frame, not the sum.

- **Measured** (Mac in India to Frankfurt, main a865505 and this branch alternating every minute or so, the same page compared; median / p90 ms). The link was shared and noisy, so the size of the gain is not settled:
  - 40 pairs, with other downloads on the link: applied -> shown 875/9015 -> 525/3466, but only 18 pages faster and 16 slower. The part after the last stylesheet, which this work changes: 162/6228 -> 78/1043, 20 faster and 9 slower. Font bytes waited for: 7.8 -> 2.6 MB.
  - 4 pairs on a quiet link: applied -> shown 346/938 -> 52/228.
  - The live lab was not run on this branch.

## Real-time media lane (live video and sound, 23 Dec)
- Tile frames and `aud` runs are a continuous track, worthless once late. They are outside the state's sequence: each goes as a `MEDIA` frame (`0x0B`, the event) with its asset right behind it, and the viewer hands it to the media module at once, so neither a page keyframe on its way nor one held for its stylesheets holds sound or pictures. Media assets live in the hub only as long as the ring; a resuming viewer gets each track from its last key frame.
- Order: control, sound, small state frames, then what the pacer's cap allows: a new document's keyframe, pictures in turn with the pieces of any other large state frame, assets. Sound is not held by the cap, but is not written into a queue longer than the viewer's 1 s playout limit, and is dropped at that age.
- Pictures are skipped before they are coded, not after: when every viewer's oldest picture has waited 50 ms for the link, the budget the encoders read is 0 and only the newest frame waits, uncoded, until the lane has drained. The frame rate falls to what the link carries and the track stays decodable. If frames must still be dropped (over `max_queue_age`), deltas that need them are not sent: the track resumes at its next key.
- Rate: the tile encoders are constant-rate (VP9 CBR) at a budget kept as WebRTC's GCC does. Pictures waiting longer than a round trip cut it at once to 85% of what that link delivers beside the sound. It grows once a second while the media used at least half of it: 50% up to what it was before the cut, 8% past it, and never past 1.25 times what the slowest viewer's link has measurably delivered beside the sound (delivering more raises that measure). A video starts from at most half of what the link last showed. A track never gets more than a full-size picture needs (about 0.16 bit per pixel per frame), and one whose share is under ~0.1 codes a smaller picture (SCHEMA.md §4.1). Opus follows the budget from 96 down to 32 kbit/s.
- The pacer believes a standing queue over its old maximum: see `pace.rs` (a queue lasting a round trip replaces the estimate with what the link delivers now; silence allows only 16 KB of bulk in flight; after a deep cut the old rate is searched for again).
- The pacer's round-trip probe holds bulk for at most a round trip (200 ms at least), as BBR's ProbeRTT: a playing video's small frames never let the bytes in flight drain to zero, and the probe used to hold every asset and media byte for good after 10 s.
- Viewer: `media.min.js` loads when the first frame with media arrives (a stream starts on whatever page). Tiles decode in order as their bytes land and show in the element's box as images (a BMP per frame: no compression step); sound plays through Web Audio on the clock above.
