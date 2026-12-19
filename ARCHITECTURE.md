# domcast architecture (one page)

v1 is recording and replay. The live parts below (the stream sink and Input) are experimental, off
unless opted into (STREAM.md), and not part of the v1 feature set.

The whole system is five parts. Each part has one job and one interface, and there are no second paths.

```
 Chrome engine ──CDP──▶ [1 Capture] ──events──▶ [3 Sink] ──▶ .dcast file
                            ▲                       └──────▶ live stream (same events)
                            │                                        │
                  [5 Input] ◀── viewer input ◀───────────────────────┤
                                                                     ▼
                                              [4 Player] renders events (file or live)
                   [2 Format] = the event + asset schema every part speaks
```

1. **Capture** (`domcast-cdp`). It reads page STATE from Chrome's engine. DOM/CSS events only say where something changed, and an engine read says what changed. It emits events. Page JS never serializes the DOM; it only reports user interactions from an isolated world. Each element's truth comes from its source: DOM for DOM, real media bytes for media files, pixel tiles only for canvas/WebGL/MSE.
2. **Format** (`domcast-format`, SCHEMA.md). A keyframe holds the full state. Events are diffs between states. Assets are content-addressed bytes. One format serves files, streams, the CLI, WASM and the player.
3. **Sink.** (The stream sink is built on top of the core in its own crate; the core never changes for it.) A file sink writes `.dcast`. A stream sink sends the same events over a WebSocket, with late join at the current keyframe, resume by sequence number, and redaction before anything leaves the machine. A slow consumer gets the newest state, never a queue.
4. **Player** (`@domcast/player`). It applies events to a sandboxed iframe, and the same code plays files and live streams. Replays are closed documents: no scripts, no network, inert links.
5. **Input** (live control only). The viewer is a remote keyboard, mouse and wheel, plus navigation and viewport size. All input goes through Chrome's own Input/Page/Browser domains, exactly as an OS would deliver it. Browser-drawn UI the page can't show from state (`<select>` pickers, JS dialogs) is drawn by the viewer and sent back as input; date/color pickers, file choosers and the context menu aren't yet (STREAM.md).

**Invariants (tested):** the recording self-verifies against the engine's final state. Replay matches live exactly (elements and words in every recording's self-check; pixels in the opt-in live-sites test). A stream equals the file. Nothing in a recording points outside it.

**Live control, kept simple:** the viewer shows effects that change no page state (the OS cursor, CSS hover/focus visuals, selection highlight) locally and instantly, with nothing to reconcile. Everything that changes state goes to the remote page, which is the single source of truth. Local prediction of state is used only where measurement on a real link showed it was needed (scroll, typing and deleting in inputs, `<select>` choices), and under one rule. Each input carries a seq number. Every frame acks the last seq it reflects. The replica equals the remote state plus the unacked inputs re-applied, so it converges by construction.
