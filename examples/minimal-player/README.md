# minimal-player

An ~80-line set of player controls built only on `@domcast/player`.

## Features
- Play / pause (`Space`)
- Timeline scrubber with click markers and elapsed/total time
- Playback speed selector (`0.5×`, `1×`, `1.5×`, `2×`)
- Copy text toggle (pauses playback and enables direct text selection inside the recorded DOM via `player.injectCSS()`)
- Full-timeline `Ctrl+F` / `Cmd+F` search via `player.search()`, jumping straight to matching timestamps

## Run Locally
`app.js` imports `@domcast/player` by its package name, so serve this folder with a dev server or
bundler that resolves npm packages (Vite, esbuild, …). It loads `./demo.dcast`, or the recording
named by `?src=`.

`domcast play --browser --wrapper` serves only the wrapper HTML, the player and the recording, not
the files next to the wrapper, so it doesn't run this example as is.

## Customize
Edit `app.js` and `style.css` freely — replace the `src` URL (or `?src=` query param) to load any `.dcast` recording.
