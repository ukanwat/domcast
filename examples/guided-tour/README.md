# guided-tour

A ~120-line click-through page built only on `@domcast/player`'s headless API (`createPlayer()`, `player.rect().screen`, `player.playUntil()`).

## Features
- Auto-derives steps from recorded `markers` (or falls back to recorded `clicks` or custom `STEPS`)
- Pulsing beacon anchored directly to `player.rect(selector).screen` — zero scale/offset math
- Smart-positioned callout tooltip that flips left/right to stay inside the frame
- Smooth lossless zoom on the highlighted element
- Step progress bar with Back, Next, and Replay controls (`ArrowLeft` / `ArrowRight`)

## Run Locally
`app.js` imports `@domcast/player` by its package name, so serve this folder with a dev server or
bundler that resolves npm packages (Vite, esbuild, …). It loads `./demo.dcast`, or the recording
named by `?src=`.

`domcast play --browser --wrapper` serves only the wrapper HTML, the player and the recording, not
the files next to the wrapper, so it doesn't run this example as is.

## Customize
Edit `CUSTOM_STEPS` in `app.js` to set your own copy, selectors, and `zoom` levels, or drop markers during capture with `domcast mark "step-name" --label "..." --selector "#el"`.
