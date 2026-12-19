# domcast-cdp-wasm

wasm-bindgen binding of `domcast-cdp`'s engine for JS hosts (published as `@domcast/engine`).
`Recorder` takes a JS `send(sessionId, method, params) -> Promise<result>` and events via
`pushEvent`, and runs the native `CdpRecorder` host flow on it (`src/binding.rs`).
`metrics` (element/word counts of a page state) builds natively too and is unit-tested there.

```sh
cargo build -p domcast-cdp-wasm --lib --target wasm32-unknown-unknown --target-dir target/wasm --profile wasm
```
