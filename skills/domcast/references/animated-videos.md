# Animated Launch Videos & 60fps MP4 Rendering

Compose studio-grade product videos with lossless DOM zoom, custom cursor followers, deterministic in-page CSS state animations, Remotion, or raw HTML + GSAP — then export frame-accurate 60fps MP4.

## 1. The `domcast export` Render Protocol

Any HTML/CSS/JS/GSAP/React/Remotion scene can render deterministically to MP4:

```bash
domcast export demo.dcast -o launch.mp4 --wrapper ./scene.html --fps 60 --dpr 2
```

Inside `./scene.html`, define the standard frame hook:
```js
window.__domcastRender = async (ms) => {
  await player.seek(ms);
  // Update camera zoom, spotlight, tooltip, 3D tilt, or titles for timestamp `ms`.
};
```
- Headless Chrome evaluates `window.__domcastRender(ms)` at exact frames `t = 0, 1000/fps, 2000/fps, ...` and pipes lossless frames directly into `ffmpeg` (muxing any optional Opus audio track cleanly).
- If no `window.__domcastRender` hook is defined, `domcast` drives `<domcast-player>` directly via `seek(ms)`.
- Zero dropped frames, zero real-time jitter, and crisp vector/font scaling at `--dpr 2`.

## 2. Lossless Zoom, Custom Cursor & In-Page State Animations

Because `.dcast` replays live DOM (not pixels), scaling the stage keeps text and SVGs razor sharp, and `injectCSS()` + `onFrame()` let you animate recorded elements directly:

```ts
import { createPlayer } from "@domcast/player";

const player = await createPlayer(stageEl, {
  src: "./demo.dcast",
  fit: "contain",
  syncAnimations: true, // scrubs doc.getAnimations() deterministically on seek()
});

// Safe, script-free CSS injected inside the sandboxed replay iframe
const disposeCss = player.injectCSS(`
  .pricing-card {
    transition: transform 350ms cubic-bezier(.2, .8, .2, 1), opacity 250ms ease;
  }
  .pricing-card[data-featured] {
    transform: scale(1.04);
    box-shadow: 0 20px 50px rgba(0, 0, 0, 0.25);
  }
  .pricing-card[data-dimmed] {
    opacity: 0.45;
  }
`);

// Deterministic per-frame DOM mutation (safe for scrubbing & MP4 rendering)
const disposeHook = player.onFrame((ms, ctx) => {
  const pro = ctx.query(".pricing-card.pro");
  const free = ctx.query(".pricing-card.free");
  if (ms >= 3200 && ms <= 6500) {
    pro?.setAttribute("data-featured", "");
    free?.setAttribute("data-dimmed", "");
  } else {
    pro?.removeAttribute("data-featured");
    free?.removeAttribute("data-dimmed");
  }
});

window.__domcastRender = async (ms) => {
  await player.seek(ms);

  // 1. Custom cursor follower in host overlay (zero scale math via cursor().screen)
  const cur = player.cursor();
  if (cur) {
    cursorEl.style.transform = `translate(${cur.screen.x}px, ${cur.screen.y}px) scale(${cur.down ? 0.85 : 1})`;
  }

  // 2. Smooth zoom toward an element using rect().screen
  const target = player.rect("#checkout-card");
  if (target && target.visible && ms >= 2000 && ms <= 6000) {
    const cx = target.screen.x + target.screen.w / 2;
    const cy = target.screen.y + target.screen.h / 2;
    cameraEl.style.transformOrigin = `${cx}px ${cy}px`;
    cameraEl.style.transform = "scale(1.35)";
  } else {
    cameraEl.style.transform = "scale(1)";
  }
};
```

> **Tip:** `syncAnimations: true` keeps both the recorded site's CSS transitions and your `injectCSS()` transitions synced to `ms` when seeking backwards or rendering frame-by-frame.

## 3. Remotion Integration (`@domcast/remotion`)

`<Domcast>` binds `useCurrentFrame()` + `delayRender()`/`continueRender()` + `doc.fonts.ready` → `player.seek(ms)`, preventing blank frames and fallback-font flicker during headless renders.

```tsx
import { AbsoluteFill, staticFile } from "remotion";
import { Domcast } from "@domcast/remotion";

export const LaunchScene = () => (
  <AbsoluteFill style={{ background: "#0b0d12" }}>
    <Domcast
      src={staticFile("app.dcast")}
      injectCSS={`
        .feature-card[data-active] {
          transition: transform 350ms cubic-bezier(.2, .8, .2, 1);
          transform: scale(1.04);
        }
      `}
      onFrame={(ms, ctx) => {
        const card = ctx.query(".feature-card");
        if (ms >= 1500 && ms <= 4500) {
          card?.setAttribute("data-active", "");
        } else {
          card?.removeAttribute("data-active");
        }
      }}
    />
  </AbsoluteFill>
);
```

See `examples/remotion-demo/` for a complete composition with spring zoom driven by `ctx.rect()`, in-page card highlighting, and title cards.

## 4. `cinetic` / Raw HTML + GSAP Pattern

Drive a paused GSAP timeline inside `window.__domcastRender(ms)`:
```js
const tl = gsap.timeline({ paused: true })
  .to(cameraEl, { scale: 1.4, duration: 0.8, ease: "power3.out" }, 1.5)
  .to(cameraEl, { scale: 1.0, duration: 0.7, ease: "power3.inOut" }, 5.0);

window.__domcastRender = async (ms) => {
  await player.seek(ms);
  tl.time(ms / 1000);
};
```

## 5. Preview & Export Checklist

1. Verify PII is stripped first: `domcast patch raw.dcast -o clean.dcast --spec patches.json --verify-no-pii`.
2. Preview locally with auto-reload: `domcast play clean.dcast --browser --watch --wrapper ./scene.html --port 4173`.
3. Render final output:
   ```bash
   domcast export clean.dcast -o launch.mp4 --wrapper ./scene.html --fps 60 --dpr 2
   # Other formats via extension or --to html|mp4|webm|gif|guide
   domcast export clean.dcast -o preview.gif --to gif --wrapper ./scene.html
   ```
4. Check asset bloat before rendering if load feels slow: `domcast inspect clean.dcast --assets --json`.
