# @domcast/engine

domcast's CDP recording engine, the recorder `domcast rec` uses, compiled to WebAssembly
(`crates/domcast-cdp-wasm`). Give it any CDP connection to a page and it produces the same
`.dcast` the CLI would. Every JS entry point uses it:

| Host | Transport |
|---|---|
| `@domcast/playwright` | `page.context().newCDPSession(page)` |
| Chrome extension | `chrome.debugger` |
| your own | anything that can send CDP commands and deliver events |

```js
import { record } from "@domcast/engine";

const rec = await record({
  // sessionId null = the page; otherwise a child session the engine auto-attached (OOPIFs).
  send: (sessionId, method, params) => cdp.send(method, params, sessionId),
  subscribe: (listener) => cdp.onEvent((method, params, sessionId) => listener(method, params, sessionId)),
}, { trace: false });
await rec.mark("checkout");
const { bytes, report } = await rec.stop(); // bytes: the .dcast; report.selfCheck: replay vs final state
```

Inside the module the host flow is the CLI's: set up domains and the isolated-world interaction
reporter, an event loop and a 50 ms tick, wait for the first keyframe; at stop a 100 ms
settle, the final state read, the self-check, asset packing and encoding. Nothing in this
package reads or serializes the DOM or CSS in JS.

`recordingMetrics(bytes)` gives element and word counts of a recording's end state (the
measure the parity tests compare). `send` rejections: `{ code, message }` for CDP errors, an
Error with `disconnected: true` or `timeout: true` otherwise.

Build: `pnpm build` (needs the wasm32 rustup toolchain, `wasm-bindgen-cli` at the version
pinned in `crates/domcast-cdp-wasm/Cargo.toml`, and optionally `wasm-opt`). Size after
`wasm-opt -Oz`: about 2.3 MB raw, 928 KB gzip, 691 KB brotli (`dist/size.json`).
