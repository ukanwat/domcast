# guided-tour

A ~120-line Supademo-style interactive click-through walkthrough built purely on `@domcast/player`'s headless API (`createPlayer()`, `player.rect().screen`, `player.playUntil()`).

## Features
- Auto-derives steps from recorded `markers` (or falls back to recorded `clicks` or custom `STEPS`)
- Pulsing beacon anchored directly to `player.rect(selector).screen` — zero scale/offset math
- Smart-positioned callout tooltip that flips left/right to stay inside the frame
- Smooth lossless zoom on the highlighted element
- Step progress bar with Back, Next, and Replay controls (`ArrowLeft` / `ArrowRight`)

## Run Locally
```bash
domcast play demo.dcast --wrapper ./examples/guided-tour/index.html --port 4173
```

## Export as a Single Offline HTML Tour
```bash
domcast export demo.dcast -o tour.html --template ./examples/guided-tour/index.html
```

## Customize
Edit `CUSTOM_STEPS` in `app.js` to set your own copy, selectors, and `zoom` levels, or drop markers during capture with `domcast mark "step-name" --label "..." --selector "#el"`.
