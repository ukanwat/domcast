# minimal-player

An ~80-line set of player controls built only on the `@domcast/player` API.

## Features
- Play / pause (`Space`)
- Timeline scrubber with click markers and elapsed/total time
- Playback speed selector (`0.5×`, `1×`, `1.5×`, `2×`)
- Copy text toggle (pauses playback and enables direct text selection inside the recorded DOM via `player.injectCSS()`)
- Full-timeline `Ctrl+F` / `Cmd+F` search via `player.search()`, jumping straight to matching timestamps

## Run Locally
```sh
domcast play demo.dcast --browser --wrapper examples/minimal-player/index.html --open
domcast export demo.dcast -o minimal-player.html --wrapper examples/minimal-player/index.html   # one self-contained file
```
`play --browser` serves the page with the files next to it, the player build (`/player.min.js`)
and the recording (`/recording.dcast`); `export` inlines the same files into one `.html`. `?src=`
loads another recording.

## Customize
Edit `app.js` and `style.css` freely — replace the `src` URL (or `?src=` query param) to load any `.dcast` recording.
