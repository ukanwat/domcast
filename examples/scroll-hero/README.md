# scroll-hero

A ~70-line page that maps its scroll position to the recording's time, built only on the `@domcast/player` API.

## Features
- Maps vertical scroll progress straight to `player.seek(ms)` with `requestAnimationFrame` throttling
- Syncs recorded CSS animations deterministically (`syncAnimations: true`)
- Anchors dynamic callout chips directly to recorded elements via `player.rect(selector).screen`
- Includes `window.__domcastRender(ms)` so the hero can also be exported to MP4

## Run Locally
```sh
domcast play demo.dcast --browser --wrapper examples/scroll-hero/index.html --open
domcast export demo.dcast -o scroll-hero.html --wrapper examples/scroll-hero/index.html   # one self-contained file
```
`play --browser` serves the page with the files next to it, the player build (`/player.min.js`)
and the recording (`/recording.dcast`); `export` inlines the same files into one `.html`. `?src=`
loads another recording.

## Customize
Edit `CALLOUTS` in `app.js` to match the timestamps (`from`/`to`) and selectors in your recording.
