# Contributing to domcast

Read DESIGN.md, SCHEMA.md and ARCHITECTURE.md first. Every mechanism follows the principles there.
domcast ships primitives: if something can be done with the existing commands, it belongs in the
skill or an example, not in a new command.

## Checks

Run these before you open a PR:

```sh
pnpm install
CHROME_NO_SANDBOX=1 cargo test --workspace        # CHROME_NO_SANDBOX only inside sandboxes
cargo clippy --workspace --all-targets -- -D warnings
pnpm test                                         # builds every package, incl. the wasm ones
pnpm --filter @domcast/player test:chrome         # real-Chrome player checks
```

Opt-in harnesses (network or long): `DOMCAST_LIVE_SITES=1 cargo test -p domcast-cdp --release
--test live_sites`, `DOMCAST_TILES=1 cargo test -p domcast-cdp --release --test tiles`.

## Docs

- Every `domcast <command> --flag` written in a Markdown, MDX or Astro file must exist:
  `cargo test -p domcast --test doc_flags` checks them against the binary's `--help`.
- The site's CLI pages and format page are generated: after changing the CLI or SCHEMA.md, run
  `python3 site/scripts/gen-docs.py` (with a release build at `target/release/domcast`);
  `python3 site/scripts/gen-docs.py --check` fails if they're out of date.
- The CLI embeds a copy of `skills/domcast` (a published crate can only read its own folder). After
  editing the skill: `rm -r crates/domcast-cli/assets/skill && cp -R skills/domcast
  crates/domcast-cli/assets/skill`; the `packaged_files` test fails if they differ.
- Any size or speed you write down is measured on the commit it ships with.

## Rust toolchain and WebAssembly

`rust-toolchain.toml` pins the stable channel with the `wasm32-unknown-unknown` target, clippy
and rustfmt, so rustup installs everything on first use. Use a **rustup** toolchain: a distro
or Homebrew `rustc` has no wasm32 standard library, and the `@domcast/core` /
`@domcast/engine` builds stop with a message saying so. If rustup isn't your default, point
`RUSTUP_HOME`/`CARGO_HOME` at it and put its `cargo/bin` first on `PATH`.

The wasm packages also need:

- `wasm-bindgen-cli` at exactly the version pinned in `crates/domcast-wasm/Cargo.toml`
  (`cargo install wasm-bindgen-cli --version 0.2.130 --locked`). Override the path with
  `WASM_BINDGEN`.
- Optionally `wasm-opt` (binaryen) for `-Oz`. Override it with `WASM_OPT`. Without it the
  build ships unoptimised wasm and warns.

wasm builds use `--target-dir target/wasm`, so they don't invalidate the native build cache.

## Cargo features

| crate | feature (default on) | what it needs | without it |
|---|---|---|---|
| `domcast` | `viewer` | the OS webview: WKWebView (macOS), WebView2 (Windows), WebKitGTK + its pkg-config files (Linux) | `domcast play` serves the recording to the browser (`--browser`) |
| `domcast`, `domcast-cdp` | `tiles` | libvpx built from vendored source (`vp9-sys`): a C compiler, `make`, `perl`, libclang (for bindgen) and, on x86_64, `nasm` | canvas/WebGL/MSE video are recorded as WebP `can` bitmaps instead of VP9 tile tracks |
| `domcast` | `audio` | libopus built from vendored source: `cmake` | `domcast live` has no sound |

For a slim build without any of them (HarfBuzz still needs a C++ compiler):
`cargo build -p domcast --no-default-features`. The package is `domcast`; its folder is
`crates/domcast-cli`.

## The player bundle

`packages/player` builds `player.min.js` (core, gate ≤ 16,384 B gzip) and the lazily loaded
`media.min.js` (tiles, synced media and audio, recorded animations and transitions; for the
file player also the state in `src/rare-state.ts`). `steps.min.js` (click-through) is loaded only for
`<domcast-player steps>`. The build copies the first two into `crates/domcast-cli/assets` and
`crates/domcast-viewer/assets`, and `steps.min.js` into the first, which embed them with `include_str!`. Never edit or
hand-merge those copies; rebuild the player.
