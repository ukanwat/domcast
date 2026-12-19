# minimal-player

An ~80-line `asciinema`-style minimal skin built purely on `@domcast/player`.

## Features
- Play / pause (`Space`)
- Timeline scrubber with click markers and elapsed/total time
- Playback speed selector (`0.5×`, `1×`, `1.5×`, `2×`)
- Copy text toggle (pauses playback and enables direct text selection inside the recorded DOM via `player.injectCSS()`)
- Full-timeline `Ctrl+F` / `Cmd+F` search via `player.search()`, jumping straight to matching timestamps

## Run Locally
```bash
domcast play demo.dcast --wrapper ./examples/minimal-player/index.html --port 4173
```

## Export as a Single Offline HTML File
```bash
domcast export demo.dcast -o demo.html --template ./examples/minimal-player/index.html
```

## Customize
Edit `app.js` and `style.css` freely — replace the `src` URL (or `?src=` query param) to load any `.dcast` recording. No build step or bundler required.
