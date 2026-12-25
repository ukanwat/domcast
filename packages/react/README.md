# @domcast/react

`<DomcastPlayer>` and the `useDomcast` hook: [`@domcast/player`](https://github.com/ukanwat/domcast/tree/main/packages/player)
for React 18 and later.

```jsx
import { DomcastPlayer } from "@domcast/react";

<DomcastPlayer src="/demo.dcast" fit="contain" onReady={(player) => player.play()} />
```

With `steps` it's a click-through demo: it waits before each recorded click, with Back and Next under
the replay. `onStep({ index, count, ms, nodeId, text })` and `onFinish({ count })` report where it is.

```jsx
<DomcastPlayer src="/demo.dcast" steps onStep={(step) => console.log(step.index)} />
```

`useDomcast(src, options)` returns the same player with its state (`ms`, `playing`, `cursor`,
`activeMarker`, `rect()`, `search()`, …) and a `ref` for the element to mount it in.

[Player docs](https://ukanwat.github.io/domcast/docs/player/) · [domcast](https://github.com/ukanwat/domcast) · MIT
