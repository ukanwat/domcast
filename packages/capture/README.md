# `@domcast/capture`

Zero-dependency TypeScript DOM, CSSOM, Shadow DOM, and interaction capture engine for the `.dcast` v1 wire format.

## Exports

- **ESM:** `dist/index.js`
- **CJS:** `dist/index.cjs`
- **Types:** `dist/index.d.ts`
- **Browser IIFE:** `dist/capture-hook.iife.js` (exposes `window.__domcastCapture` for CDP `Page.addScriptToEvaluateOnNewDocument` and Chrome MV3 content scripts)

## Usage

```ts
import { createCapture } from "@domcast/capture";

const cap = createCapture({
  rollingMs: 30_000,
  trace: true,
  onEvent: (ev) => console.debug(ev),
  onAsset: (asset) => {
    // Upload/hash asset and return `dcast://a/<hash>` to rewrite inline
  },
});

cap.start();
cap.mark("checkout-clicked", { step: 2 }, { label: "Clicked checkout" });
const doc = cap.exportJson();
cap.stop();
```

### CDP / Extension Bridge Mode

If `window.__domcastEmit(event)` or `window.__domcastAsset(url, hint)` are defined on `window`, `@domcast/capture` automatically streams structured events and asset hints directly to them with zero polling.

## Build & Test

```bash
pnpm build
pnpm typecheck
pnpm test
```
