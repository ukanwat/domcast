# remotion-demo

Clean Remotion composition using `@domcast/remotion` (`<Domcast>`).

## Features
- Frame-accurate `<Domcast>` playback (`useCurrentFrame()` + `delayRender()`/`continueRender()` + `doc.fonts.ready` → `player.seek(ms)`)
- Smooth spring zoom centered on a target element via `ctx.rect()`
- In-page CSS card highlight driven deterministically with `injectCSS` + `onFrame()`
- Minimal opening title card

## Setup
Copy this directory (or link workspace packages inside the monorepo), drop a recording at `public/app.dcast`, and run:

```bash
pnpm install
pnpm start     # open Remotion Studio
pnpm build     # render out/launch.mp4
```

## Customize
Edit `focusSelector` and `defaultProps` in `src/Root.tsx`, or adjust the highlight/zoom timing (`1600`/`4400` ms and `fps * 1.6`/`fps * 4.4`) in `src/DemoVideo.tsx`.
