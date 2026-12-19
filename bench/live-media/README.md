# Live media check (video, canvas, WebGL, sound)

Self-served fixtures for `domcast live`, measured from a headless viewer through the stream.

`domcast live` is experimental: start it with `--experimental`.

- `mk.sh` (on the host running `domcast live`): makes `av.webm` (30 fps 640x360; a white square
  flashes for one frame at every whole second while a 1 kHz beep plays for 50 ms) and the
  MSE parts; serve the folder with `python3 -m http.server 8000 --bind 127.0.0.1`.
- Pages: `video.html` (plain `<video src>`), `mse.html` (MediaSource, two SourceBuffers),
  `canvas.html` (2D animation), `webgl.html` (WebGL scene). The canvas pages draw the page's
  clock as 24 bars, so the viewer reads glass-to-glass latency from the pixels it shows.
- `node fx.mjs <viewerUrl> <page|URL|stay> <outDir> [seconds]`: fps shown, capture-to-shown and
  glass-to-glass latency, sound arrival and playout delay, A/V drift (flash vs beep onset),
  bytes per second.

The viewer Chrome is muted (`--mute-audio`, and Web Audio rerouted to a MediaStream sink): it
never plays sound on the machine running it. Sync is measured from decoded PCM and timestamps.
