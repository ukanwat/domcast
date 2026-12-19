# domcast live lab

Live is experimental (not part of v1): `start-remote.sh` sets `DOMCAST_EXPERIMENTAL=1`.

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

## All on one Mac, free: `local.sh`

    tools/live-lab/local.sh up            # one container: 3 CPUs, 3 GB; RTT ~160 ms, 1.5 MB/s both ways
    tools/live-lab/local.sh run <rev>     # builds that revision for Linux (cached), live + real, scorecard
    tools/live-lab/local.sh spell 75 5    # a slow spell: 75 KB/s for 5 s
    tools/live-lab/local.sh down all      # container, build volume and images

The remote side (hub, Chromium, PulseAudio, site, probe) is the container; the viewer is one muted
Chrome on the Mac. `local/net.sh` shapes the lab's ports only (netem, half the round trip each way),
so the remote browser loads real sites at full speed. To compare revisions, alternate them (`live
<rev> <out>`) and score every live run against the same two or more `real` runs: a reference run's
flicker count alone varies by a third. The container uses the Mac's `/etc/hosts`.
