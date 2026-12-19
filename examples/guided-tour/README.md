# guided-tour

A ~120-line click-through page built only on `@domcast/player`'s headless API (`createPlayer()`, `player.rect().screen`, `player.playUntil()`).

## Features
- Auto-derives steps from recorded `markers` (or falls back to recorded `clicks` or custom `STEPS`)
- Pulsing beacon anchored directly to `player.rect(selector).screen` — zero scale/offset math
- Smart-positioned callout tooltip that flips left/right to stay inside the frame
- Smooth lossless zoom on the highlighted element
- Step progress bar with Back, Next, and Replay controls (`ArrowLeft` / `ArrowRight`)

## Run Locally
```sh
domcast play demo.dcast --browser --wrapper examples/guided-tour/index.html --open
domcast export demo.dcast -o guided-tour.html --wrapper examples/guided-tour/index.html   # one self-contained file
```
`play --browser` serves the page with the files next to it, the player build (`/player.min.js`)
and the recording (`/recording.dcast`); `export` inlines the same files into one `.html`. `?src=`
loads another recording.

## Customize
Edit `CUSTOM_STEPS` in `app.js` to set your own copy, selectors, and `zoom` levels, or drop markers during capture with `domcast mark "step-name" --label "..." --selector "#el"`.
