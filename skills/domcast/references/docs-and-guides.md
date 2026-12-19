# Docs, Embeds, Scroll Heroes & Automated SOPs

Ship lightweight, offline-safe interactive demos inside documentation, blogs, landing pages, and Markdown runbooks — with real copyable text and full-timeline search.

## 1. Zero-Config Docs Embed (`<domcast-player>`)

One-line Web Component for docs, READMEs, and blog posts:
```html
<script type="module" src="https://utkarshkanwat.com/domcast/player.js"></script>
<domcast-player src="demo.dcast" controls copy-mode search></domcast-player>
```
- `copy-mode` lets readers pause and select/copy real text or code straight off the recorded DOM.
- `search` enables Ctrl+F across **every** recorded DOM state across the entire timeline (not just the visible frame).
- Runs inside `<iframe sandbox="allow-same-origin">` (never `allow-scripts`) with a strict CSP (`default-src 'none'; style-src 'unsafe-inline' blob: data:; img-src blob: data:; font-src blob: data:; media-src blob: data:;`) — zero JS execution and zero outbound network requests.

## 2. Standalone Offline `.html` Bundles

Pack a `.dcast` recording and the minified ≤15 KB player into a single self-contained `.html` file you can drop on GitHub Pages, S3, email, or a static site:

```bash
# Default minimal skin
domcast export clean.dcast -o demo.html --template minimal

# Built-in tour starter
domcast export clean.dcast -o tour.html --template tour

# Custom HTML wrapper (e.g. your own brand chrome or scroll hero)
domcast export clean.dcast -o branded.html --template ./my-wrapper.html
```

Always sanitize first so the published bundle contains no PII or secrets (`--verify-no-pii` exits `6` if anything leaks):
```bash
domcast patch raw.dcast -o clean.dcast --spec patches.json --verify-no-pii
domcast opt clean.dcast -o opt.dcast
domcast export opt.dcast -o demo.html --template minimal
```

### Freeze One Moment as a Static Page
For a docs page, an issue, or a crawlable snapshot, export the DOM itself at one instant: no
player, no script, no network, text selectable, assets inlined.
```bash
domcast export opt.dcast --at 3.2s -o page.html --json   # report: viewport, scroll, approximations
```
Open it at the reported `viewport` to match the recording exactly. Inner scrolled elements open at
scroll 0 (listed in `approximations`).

### Experimental: Another Viewport or Theme
```bash
domcast export opt.dcast -o mobile.html --viewport 390x844 --theme dark          # player bundle
domcast export opt.dcast --at 3.2s -o mobile-page.html --viewport 390x844 --theme dark
```
Layout reflows live for the new size and evaluates `prefers-color-scheme` for the new theme.
Recorded scroll offsets are applied as-is and the cursor follows its target element, so both are
approximate. In code:
```js
import { retarget, retargetCursor } from "@domcast/player/extras";
const player = await createPlayer(el, { src, transform: retarget({ viewport: { w: 390, h: 844 }, colorScheme: "dark" }) });
const cur = retargetCursor(player); // cur.cursor() follows the pointer's target element
```

## 3. Programmatic Search & Copy Mode (`@domcast/player`)

Build custom docs chrome around real DOM search:
```ts
import { createPlayer } from "@domcast/player";

const player = await createPlayer(mountEl, {
  src: "./opt.dcast",
  fit: "contain",
  copyMode: true,
});

// Search every DOM state across the entire timeline
const hits = player.search("webhook");
// hits: [{ ms, nodeId, snippet, rect }]
if (hits.length > 0) {
  await player.seek(hits[0].ms);
}
```

## 4. Stripe / Linear-Style Scroll-Driven Product Heroes

Bind vertical scroll progress straight to `player.seek(ms)` inside a sticky viewport, and anchor callouts to live elements with `player.rect(sel).screen`:

```js
const section = document.querySelector(".scroll-story");
const meta = player.meta(); // { durationMs, viewport, pages, clicks, markers, hasAudio }

let ticking = false;
window.addEventListener("scroll", () => {
  if (ticking) return;
  ticking = true;
  requestAnimationFrame(async () => {
    ticking = false;
    const rect = section.getBoundingClientRect();
    const scrollable = Math.max(1, section.offsetHeight - window.innerHeight);
    const progress = Math.min(1, Math.max(0, -rect.top / scrollable));
    const ms = Math.round(progress * meta.durationMs);
    await player.seek(ms);

    const anchor = player.rect("#deploy-status");
    if (anchor && anchor.visible) {
      callout.style.transform = `translate(${anchor.screen.x}px, ${anchor.screen.y - 48}px)`;
    }
  });
}, { passive: true });
```

See `examples/scroll-hero/` for a complete ~70-line forkable starter.

## 5. Automated Markdown SOPs (`export ... -o guide.md`)

Turn a recorded flow into a clean step-by-step guide with element-cropped PNGs around every click:
```bash
domcast export clean.dcast -o guide.md --crop-pad 48
```
Use `domcast mark` during capture (see [interactive-demos.md](interactive-demos.md)) to give steps crisp names and labels, and run `domcast patch --verify-no-pii` before exporting so screenshots never capture sensitive fields.

## 6. Inspecting Embed Size Budgets

Before shipping a `.dcast` file into docs or a landing page, audit byte breakdown by timeline, fonts, images, canvas, and audio:
```bash
domcast inspect opt.dcast --assets --json
```
If fonts dominate, confirm you did not pass `--no-subset-fonts` to `domcast opt`. If raster images dominate, lower `--webp-quality` (default `82`).
