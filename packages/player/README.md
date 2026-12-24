# @domcast/player

Plays `.dcast` recordings in the browser: a `<domcast-player>` element and a headless JS API. No
dependencies. The recording is mounted in a sandboxed iframe with a strict CSP; its scripts don't
run and it makes no network requests.

```html
<script type="module">
  import "@domcast/player/element"; // defines <domcast-player>
</script>
<domcast-player src="demo.dcast" controls search></domcast-player>
```

```js
import { createPlayer } from "@domcast/player";

const player = await createPlayer(document.querySelector("#stage"), { src: "demo.dcast", fit: "contain" });
await player.seek(4200);
player.play();
player.search("review"); // [{ ms, nodeId, snippet, rect }]
```

Recordings with canvas or WebGL tiles, synced media, or recorded animations also load a second
script, `media.min.js` (exported as `@domcast/player/media`). By default it is looked up next to the
player script. With a bundler, copy it to your static files and pass its URL as `mediaModule`.

`<domcast-player steps>` turns a recording into a click-through demo. It loads `steps.min.js`
(`@domcast/player/steps`) from next to the player script; with a bundler, load that file yourself first.

[Player docs](https://ukanwat.github.io/domcast/docs/player/) · [domcast](https://github.com/ukanwat/domcast) · MIT
