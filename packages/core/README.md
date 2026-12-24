# @domcast/core

The domcast toolchain for JavaScript: decode, inspect, search, diff, patch, redact, edit, concat, verify and optimise `.dcast` recordings in Node or the browser.

It isn't a port. The package is the CLI's own Rust code (`domcast-format` + `domcast-opt`) compiled to WebAssembly, so every function gives the same output as the matching `domcast … --json` command. The test suite checks this: it runs each operation through both the CLI and this package and requires byte-identical archives and identical JSON (see [Parity](#parity)).

Playback is a separate package. [`@domcast/player`](../player) stays a tiny zero-dependency script. Use `@domcast/core` for tooling: agents, scripts, editors, CI.

```js
import { readFile, writeFile } from "node:fs/promises";
import { inspect, search, patch, redactPii, verifyNoPii, trim } from "@domcast/core";

const rec = await readFile("checkout.dcast");

await inspect(rec);                                   // = domcast inspect checkout.dcast --json
await inspect(rec, { at: 4200, selector: "form" });   // = --at 4.2s --selector form
await search(rec, "payment failed");                  // = --search "payment failed"

const { bytes } = await patch(rec, [
  { op: "redact", selector: ".api-key, [data-pii]" },
  { op: "replace", match: "re:/acme-internal/i", with: "example" },
]);
const clean = await redactPii(bytes);
console.log((await verifyNoPii(clean.bytes)).ok);     // true

const short = await trim(clean.bytes, { start: 1000, end: 9000 });
await writeFile("checkout.share.dcast", short.bytes);
```

## Install and load

```sh
pnpm add @domcast/core
```

The package exports two WebAssembly modules from the same Rust crate (`crates/domcast-wasm`, split by cargo feature):

| Import | What it does | Size (wasm-opt -Oz) |
| --- | --- | --- |
| `@domcast/core` | decode, encode, inspect, search, diff, patch, redactPii, verifyNoPii, edit / trim / cut / speed / compressIdle, concat, verify | 1.82 MB raw, **707 KB gzip**, 520 KB brotli |
| `@domcast/core/opt` | `opt`: asset GC and dedup, PNG/JPEG → WebP, font subsetting, keyframe rebalancing (it brings in the image and font stacks) | 3.04 MB raw, **1.18 MB gzip**, 868 KB brotli |

Both load lazily. Nothing is fetched or compiled until you first call a function (or call `init()`). The opt module only loads if you import `@domcast/core/opt`, so code that never optimises never downloads it. In a browser, a dynamic `import("@domcast/core/opt")` defers it until it's needed.

Conditional exports choose the build:

- **Node** (`"node"` condition) reads `dist/*_bg.wasm` from disk.
- **Browsers and bundlers** (`"default"`) fetch the wasm from `new URL("../dist/core_bg.wasm", import.meta.url)`. Vite, webpack 5, esbuild and Rollup recognise that pattern and copy the file. If you serve the wasm from somewhere else (a CDN, or with custom headers), call `init()` first:

```js
import { init, inspect } from "@domcast/core";
await init("https://cdn.example.com/domcast/core_bg.wasm"); // URL, Response, bytes or WebAssembly.Module
```

All functions are async and take `.dcast` bytes as a `Uint8Array`, `ArrayBuffer` or Node `Buffer`. Operations that change a recording return `{ bytes, report }`, where `bytes` is the new archive and `report` is the JSON the CLI prints for that command. Times are integer milliseconds: `{ at: 4200 }` here is `--at 4.2s` in the CLI.

## API

Full types are in [`lib/index.d.ts`](lib/index.d.ts) and [`lib/opt.d.ts`](lib/opt.d.ts).

### Reading

#### `decode(bytes) → { doc, flags, assets }`

Returns the document (the JSON described in [SCHEMA.md](../../SCHEMA.md)), the header flags (`1` audio, `2` trace, `4` sanitized), and a `Map` from asset hash to asset bytes.

#### `encode(doc, assets?, { flags, timeline }?) → Uint8Array`

The reverse of `decode`. `doc.assets` is the asset table: every entry needs bytes in `assets`, and offsets and lengths are recomputed. `encode(decode(x))` reproduces `x` byte for byte. `timeline: "json"` stores the timeline as plain gzipped JSON, as domcast did before 1.1, for players and tools older than that; the default, `"structured"`, is much smaller ([SCHEMA.md §1.1](../../SCHEMA.md)).

```js
const { doc, assets, flags } = await decode(rec);
doc.meta.title = "Checkout (redacted)";
const out = await encode(doc, assets, { flags });
```

#### `inspect(bytes, options?)`

`domcast inspect --json`.

- Without `at`, it returns the level-1 summary: title, url, duration, pages, clicks, console errors, failed requests, markers, stats. `fields: "meta,errors"` filters it like `--fields`.
- With `at`, it returns `{ t_ms, url, title, viewport, content, truncated }`. `content` is the semantic tree of the DOM at that time, or HTML with `raw: true`. You can narrow it with `selector`, `around` (node id), `depth` (default 6) and `maxChars` (default 8000).
- A selector that matches nothing rejects with `code: "SELECTOR_NOT_FOUND"`. An invalid selector rejects with `"INVALID_SELECTOR"`.

#### `search(bytes, query) → SearchHit[]`

`--search`. Case-insensitive text search over the whole timeline: `{ t_ms, node_id, snippet }[]`.

#### `diff(bytes, { from, to }) → TimelineDiff`

`--diff from..to`. A semantic diff between two times in one recording: URL and title change, DOM nodes added and removed, input changes, and network calls in between. `from` must be ≤ `to`.

### Changing

#### `patch(bytes, rules, { dryRun }?) → { bytes, report }`

`domcast patch --spec rules.json`. `rules` uses the same `patches.json` format: `{ ops: [...] }`, or just the array. Each op is one of:

```js
{ op: "replace", match: "real@corp.com", with: "alex@acme.dev", selector?, range? }
{ op: "redact",  selector?: ".card-number", match?: "re:/\\d{4}-\\d{4}/", placeholder?, blur?, blur_class?, range? }
{ op: "remove",  selector: ".cookie-banner", range? }
{ op: "set",     selector: ".plan", attr: "data-plan", value: "pro" /* null removes */, range? }
```

`match` takes a literal, `re:/pattern/flags`, or `"preset:pii"`. `range` is `[startMs, endMs]`. The report is `{ op_matches, total_matches, applied }`. With `dryRun: true` you get only the counts, and `bytes` is empty.

#### `redactPii(bytes) → { bytes, report }`

Replaces every email, JWT, API key (`sk-…`, `ghp_…`, `github_pat_…`, `AKIA…`) and Luhn-valid card number with `[REDACTED]`. It covers DOM text, attributes, input values, console logs, network URLs and bodies, and marker labels. This is the same as the patch op `{ op: "redact", match: "preset:pii" }`, so the CLI equivalent is `domcast patch in.dcast --spec pii.json`.

#### `verifyNoPii(bytes) → { ok, findings }`

Lists any PII still in the recording (`findings[]` has `kind`, `location`, `t_ms`, `node_id` and a masked `preview`). `ok` is `false` exactly when `domcast patch --verify-no-pii` would exit with code 6.

#### Timeline edits → `{ bytes, report: { duration_ms } }`

| Function | CLI |
| --- | --- |
| `trim(bytes, { start, end })` | `edit --trim start..end` |
| `cut(bytes, { start, end })` or `cut(bytes, [{…}, {…}])` | `edit --cut … [--cut …]` |
| `speed(bytes, 2)` / `speed(bytes, { start, end, factor })` | `edit --speed 2x` / `--speed start..end=2x` |
| `compressIdle(bytes, { threshold })` | `edit --compress-idle threshold` (pauses longer than `threshold` shrink to min(threshold/3, 500 ms)) |
| `edit(bytes, { trim, cuts, speed, speedRanges, compressIdle })` | any combination in one pass, like one `edit` call with several flags |

#### `concat([a, b, …]) → { bytes, report: { inputs, duration_ms, pages } }`

`domcast concat`. Joins recordings in order into one timeline.

### Checking

#### `verify(bytes) → { ok, sanitized, violations }`

`domcast verify --json` without `--browser`. It checks the structural invariants (format version, monotonic timestamps, a consistent asset table, no dangling asset references, no forbidden tags, attributes or URIs, no external URLs) and that the sanitized flag is set.

### Optimising: `@domcast/core/opt`

```js
const { opt } = await import("@domcast/core/opt");
const { bytes, report } = await opt(rec, { webpQuality: 82, keyframeEvery: 5000 });
// report: { assets_before, assets_after, webp_converted, fonts_subsetted, font_bytes_saved, … }
```

Options map to `domcast opt` flags: `webpQuality`, `keyframeEvery` (ms), `subsetFonts: false` (`--no-fonts`), `webp: false` (`--no-webp`), `stripProvenance` (`--strip-provenance`).

### Errors

Failures reject with an `Error` whose `code` is the CLI's `--json` error code, for example `INVALID_DCAST` (or, for a malformed file, `ASSET_OUT_OF_BOUNDS`, `ASSET_RANGE_OVERLAP` or `JSON_TOO_DEEP`; for a file that needs a newer reader, `UNSUPPORTED_FEATURE`), `INVALID_SELECTOR`, `SELECTOR_NOT_FOUND`, `NO_KEYFRAME`, `INVALID_RANGE`, `INVALID_SPEC`, `INVALID_PATCH` or `EDIT_FAILED`.

```js
try {
  await inspect(rec, { at: 2000, selector: "#missing" });
} catch (e) {
  if (e.code === "SELECTOR_NOT_FOUND") { /* … */ }
}
```

## Parity

`pnpm test` runs three suites:

- `tests/parity.test.mjs` builds the `domcast` CLI (or uses `$DOMCAST_CLI`) and runs every operation both ways on real recordings, `tests/fixtures/*.dcast`, which were recorded with `domcast rec` (see [fixtures](tests/fixtures/README.md)). Two extra inputs are built at test time: a synthetic one with clicks, markers, inputs, logs, failing requests and every PII kind, and, on macOS, one with a TrueType web font. Archives must be byte-identical and JSON identical, including error codes.
- `tests/browser.test.mjs` loads the web build in headless Chrome. It runs decode, inspect, patch, redactPii, verify and the lazily loaded opt module, then checks that the results (archive sha256 and JSON) equal Node's. It is skipped when Chrome isn't installed (set `CHROME` to point at it).
- `pnpm typecheck` compiles `tests/types.ts` against the published typings.

## Building

`pnpm build` (`scripts/build.mjs`) does four things for each module (`core`, `opt`):

1. Runs `cargo build -p domcast-wasm --target wasm32-unknown-unknown --profile wasm --features <module>`. The `wasm` profile sets `opt-level = "z"`, LTO, one codegen unit and `panic = "abort"`, and applies only to this build.
2. Runs `wasm-bindgen --target web`.
3. Runs `wasm-opt -Oz`.
4. Writes `dist/size.json`.

You need:

- a rustup toolchain with `rustup target add wasm32-unknown-unknown` (`RUSTUP_HOME` and `CARGO_HOME` are honoured)
- `wasm-bindgen-cli` at the exact version pinned in `crates/domcast-wasm/Cargo.toml`: `cargo install wasm-bindgen-cli --version 0.2.130 --locked`
- optionally `wasm-opt` (`cargo install wasm-opt --locked`). Without it the build still works, but the wasm isn't size-optimised.

Set `WASM_BINDGEN` or `WASM_OPT` to override the tool paths.
