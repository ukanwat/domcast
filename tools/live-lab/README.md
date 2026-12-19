# domcast live lab

A deterministic test site and one command that runs the same scripted session twice — in a real
Chrome loading the site directly, and through `domcast live` — and prints a scorecard of the
differences (latency, flicker, final pixels, missing effects). Results: `LIVE-LAB.md` (research notes).

- `server.mjs`, `site/`: the site (menus with CSS and JS hover, buttons, tabs, modal, SPA routing,
  a long lazy list, a form, canvas and video, a same-origin frame, stretched-link cards, a ticker,
  an inline link and span in running text, a panel a click slides in by toggling a class).
  No randomness; fixed webfonts (the sandbox's Inter and Noto Sans Mono, served as `LabSans` and
  `LabMono`); fixed transition timings; the canvas and ticker are time-locked to the wall clock.
- `probe.mjs`: on the sandbox, the remote page's DOM checkpoint (`window.__lab()`) and handler log.
- `script.mjs`: the session (pointer paths at 60 Hz, hover pauses, clicks, typing, a wheel fling).
- `lab.mjs`: the driver (Mac, headless Chrome with `--mute-audio`): screencast frames, input times,
  regions, checkpoints, and the live player's per-stage trace.
- `score.py`: the scorecard. `strip.py`: a filmstrip of one step (real on top, live below).
  `prof.mjs`: the live viewer's frame rate and CPU profile.

Run (personal Daytona key from the keychain; a researcher-test sandbox with a release build of
`domcast` at `~/dc/target/release/domcast`):

    tools/live-lab/lab.sh start <sandbox-id> [domcast binary]   # site 8080, live 8787/8788, probe 9100
    tools/live-lab/lab.sh run <sandbox-id> <outDir>             # live, then real, then the scorecard

`start` writes the signed preview URLs to `~/.domcast-lab-urls` (mode 600; they are credentials).
The real run loads the same site from the same sandbox through the same preview proxy (the same
network path) at the replica's exact viewport. Timing runs wait until the Mac's load is under 20.
