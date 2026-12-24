# domcast-opt

Operations on `.dcast` recordings: optimise (font subsetting, WebP, asset dedup), patch and redact
the recorded DOM, edit the timeline and concatenate. `domcast opt`, `patch`, `edit` and `concat` are
built on it.

| Feature | What it adds | Needs |
|---|---|---|
| `harfbuzz` | layout-preserving font subsetting with HarfBuzz's subsetter (vendored, Old MIT: `vendor/harfbuzz/COPYING`) | a C++ compiler; not wasm32 |
| `html` | the `insert` op of `patch` (an HTML parser) | |

Part of [domcast](https://github.com/ukanwat/domcast). The Rust API serves the `domcast` command and
may change between versions.
