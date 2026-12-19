# player: `<domcast-player>` and the headless API

`@domcast/player` plays `.dcast` files in any modern browser. It has no dependencies and the
standalone bundle (`player.min.js`) is under 15 KB gzipped. The recording is mounted in a sandboxed
iframe with a strict CSP: no scripts from the recording run, and it can't make network requests.

## Element

```html
<script src="player.min.js"></script>
<domcast-player src="demo.dcast" controls copy-mode search autoplay loop></domcast-player>
```

Attributes: `src`, `controls`, `copy-mode`, `search`, `fit` (`contain` | `cover` | `none`),
`autoplay`, `loop`, `rate`. The element fires `load` (detail: `meta()`) and exposes the API below as
`element.player`.

## API

```ts
import { createPlayer } from "@domcast/player";

const player = await createPlayer(el, { src: "demo.dcast", fit: "contain", copyMode: true });
await player.seek(4200);
await player.playUntil(8500);
player.play(); player.pause(); player.setRate(1.5);

player.search("review");          // [{ ms, nodeId, snippet, rect }]
player.rect("#create-btn");       // { x, y, w, h, visible, screen } | null
player.cursor();                  // { x, y, screen, down, clicking, targetId?, selector? }
const undo = player.injectCSS(".card { outline: 2px solid red }");
const off = player.onFrame((ms, ctx) => { /* ctx: { ms, doc, byId, query, rect, cursor } */ });
player.on("click", (e) => {});    // also: navigate, marker, console, network, state, time
player.meta();                    // { durationMs, viewport, pages, clicks, markers, hasAudio, … }
player.setCopyMode(true);
player.destroy();
```

The full types are in [packages/player/src/types.ts](../packages/player/src/types.ts).

<!-- TODO(merge): @domcast/core (w25-core) and live streams (w25-stream) add a stream source; document here after merging. -->
