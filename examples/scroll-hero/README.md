# scroll-hero

A ~70-line Stripe/Linear-style scroll-driven sticky product story powered by `@domcast/player`.

## Features
- Maps vertical scroll progress straight to `player.seek(ms)` with `requestAnimationFrame` throttling
- Syncs recorded CSS animations deterministically (`syncAnimations: true`)
- Anchors dynamic callout chips directly to recorded elements via `player.rect(selector).screen`
- Includes `window.__domcastRender(ms)` so the hero can also be exported to MP4

## Run Locally
```bash
domcast play demo.dcast --wrapper ./examples/scroll-hero/index.html --port 4173
```

## Customize
Edit `CALLOUTS` in `app.js` to match the timestamps (`from`/`to`) and selectors in your recording.
