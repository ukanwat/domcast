# scroll-hero

A ~70-line page that maps its scroll position to the recording's time, built only on `@domcast/player`.

## Features
- Maps vertical scroll progress straight to `player.seek(ms)` with `requestAnimationFrame` throttling
- Syncs recorded CSS animations deterministically (`syncAnimations: true`)
- Anchors dynamic callout chips directly to recorded elements via `player.rect(selector).screen`
- Includes `window.__domcastRender(ms)` so the hero can also be exported to MP4

## Run Locally
`app.js` imports `@domcast/player` by its package name, so serve this folder with a dev server or
bundler that resolves npm packages (Vite, esbuild, …). It loads `./demo.dcast`, or the recording
named by `?src=`.

`domcast play --browser --wrapper` serves only the wrapper HTML, the player and the recording, not
the files next to the wrapper, so it doesn't run this example as is.

## Customize
Edit `CALLOUTS` in `app.js` to match the timestamps (`from`/`to`) and selectors in your recording.
