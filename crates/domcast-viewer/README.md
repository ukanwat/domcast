# domcast-viewer

Native window for `.dcast` recordings. It runs the embedded zero-dependency
`@domcast/player` on the **OS webview** through [`wry`](https://crates.io/crates/wry) +
[`tao`](https://crates.io/crates/tao) (the libraries under Tauri): WKWebView on macOS,
WebView2 on Windows, WebKitGTK on Linux. No Electron, no bundled browser, no localhost
server, no network.

```sh
cargo run -p domcast-viewer --example open -- recording.dcast [start_ms]
cargo run -p domcast-viewer --bin domcast-viewer -- a.dcast b.dcast --start 1500 --autoplay --loop
```

## API

```rust
use domcast_viewer::{ViewerOptions, ViewerError, open, run, check_file, read_title};

// One file; blocks until the window is closed.
open(Path::new("demo.dcast"), ViewerOptions::default())?;

// Zero or more files, one window each (what file associations launch).
// With no files it waits ~0.7 s for the macOS open-file Apple Event, then shows an
// empty window that accepts drag-and-drop and Cmd/Ctrl+O.
run(vec![a, b], ViewerOptions { autoplay: true, ..Default::default() })?;
```

`ViewerOptions`:

| field | default | meaning |
|---|---|---|
| `title: Option<String>` | recording `meta.title`, else file name | window title |
| `size: Option<(u32, u32)>` | recording viewport + 41 px control bar, clamped to 480×320 ..= 1440×960 | inner size, logical px |
| `start_ms: u64` | 0 | seek before the first frame |
| `autoplay: bool` | false | |
| `loop_playback: bool` | false | |
| `copy_mode: bool` | false | start paused with selectable, copyable text |

Hidden (`#[doc(hidden)]`, for tests): `snapshot: Option<PathBuf>` renders the first
recording, writes a PNG of the webview (WKWebView `takeSnapshot`, macOS only) and exits.
`drop_after_load: Option<PathBuf>` (used with `snapshot`) opens a second file through
the same event a drag-and-drop sends, then takes the snapshot.

Errors are `ViewerError`. `exit_code()` follows the CLI contract (SCHEMA.md §6):
`3` = file missing or unreadable, `2` = not a `.dcast`, `1` = window, webview or player
failure.

Constraints: call `open`/`run` **from the main thread, once per process**. AppKit
requires the main thread, and tao's event loop can't be recreated on macOS. The
function returns once the last window closes. It uses `run_return`, so the process
isn't exited for you.

## How `domcast play` should call it

`crates/domcast-cli` is being rewritten on another branch, so it isn't wired yet. The
intended shape:

```toml
# crates/domcast-cli/Cargo.toml
[features]
default = ["viewer"]
viewer = ["dep:domcast-viewer"]
[dependencies]
domcast-viewer = { path = "../domcast-viewer", optional = true }
```

```rust
/// domcast play [FILE...] [--start MS] [--autoplay] [--loop] [--copy] [--title T] [--size WxH]
#[cfg(feature = "viewer")]
fn cmd_play(args: PlayArgs) -> ExitCode {
    let opts = domcast_viewer::ViewerOptions {
        title: args.title,
        size: args.size,               // parse "WxH"
        start_ms: args.start.unwrap_or(0),
        autoplay: args.autoplay,
        loop_playback: args.r#loop,
        copy_mode: args.copy,
        ..Default::default()
    };
    // run(), not open(): file associations may pass 0 files (macOS) or several.
    match domcast_viewer::run(args.files, opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => { eprintln!("domcast: {e}"); ExitCode::from(e.exit_code() as u8) }
    }
}
```

- Ignore a `-psn_…` argument; older macOS passes one when launching from Finder.
  `src/main.rs` shows the full flag parsing, and the bin is the reference.
- `play` is a GUI command. Don't start the tokio runtime before calling it (it must run
  on the main thread). Call it straight from `main` after argument parsing.
- On Windows, a console-subsystem `domcast.exe` launched by double-click flashes a
  console window. Either accept that, or point the association at a small
  `domcast-viewer.exe` built with `#![windows_subsystem = "windows"]` (this crate's bin
  plus that attribute).

## Security model

- Everything comes from the `domcast://` custom protocol (`http://domcast.localhost`
  on Windows, where WebView2 maps custom schemes): the page, `player.js` (embedded
  with `include_str!`), and `/rec/<n>.dcast`, read from disk on request. Only the
  current recording's URL resolves. Nothing else on disk is reachable.
- CSP (HTTP header **and** `<meta>`, checked equal by a test):
  `default-src 'none'; script-src 'self'; connect-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' blob: data:; font-src 'self' blob: data:; media-src 'self' blob: data:; frame-src 'self' blob:; base-uri 'none'; form-action 'none'; object-src 'none'`.
  There's no remote origin anywhere, and no `unsafe-eval`.
- The recording still replays inside the player's `<iframe sandbox="allow-same-origin">`
  (never `allow-scripts`) with the player's own iframe CSP (SCHEMA.md §5). The viewer
  doesn't touch that.
- The navigation handler allows only our origin, `about:` and `blob:`, so recorded
  `https://` links clicked in copy mode can't load. `window.open` is denied. Dropped
  files never navigate the webview. Devtools are on in debug builds only.

## Window chrome

The player's own `<domcast-player controls search copy-mode>` bar provides play/pause,
scrubber, time, speed (1/1.25/1.5/2×), the copy-mode toggle and timeline search
(Cmd/Ctrl+F). The viewer adds:

- Space = play/pause, ←/→ = seek ±5 s, even when focus is on the page (keyboard
  shortcuts aren't exercised by a test: no synthetic input).
- **Drag-and-drop** a `.dcast` onto the window to replace its recording (the title
  follows). Non-`.dcast` drops are ignored. Corrupt files show an error page.
- **Cmd/Ctrl+O** opens a file picker (`rfd`: native NSOpenPanel / IFileDialog / GTK).
- macOS menu bar (`muda`): Open…, Close Window, Copy, Select All, Minimize, Full
  Screen, Quit. Without it, Cmd+Q, Cmd+W and Cmd+C don't work in a WKWebView window.
- Opening a file while the app is running (Finder double-click, `open x.dcast`) opens a
  new window in the same process.

## Binary size

Measured with two probe binaries that differ only by a call to `domcast_viewer::open`
(both already link serde_json + flate2, as the CLI does). macOS arm64, rustc 1.96.1:

| profile | without | with | delta |
|---|---:|---:|---:|
| default `release` | 582,368 B | 2,213,264 B | **+1.56 MiB** |
| `release`, stripped | 477,072 B | 1,785,992 B | **+1.25 MiB** |
| `lto="fat"`, `codegen-units=1`, `opt-level="s"`, `strip=true` | 369,088 B | 1,260,448 B | **+0.87 MiB** |

The embedded player is 42 KB of that. The rest is wry/tao/objc2 bindings, muda and
rfd. For scale, today's `domcast` CLI (main, af59fc2) is 431,248 B (341,528 B
stripped), so the viewer roughly quadruples it. A `viewer` cargo feature (default on)
lets slim builds drop it. `Domcast.app` is 2.1 MB.

## Packaging (file association)

See `packaging/`. Nothing is signed.

- **macOS**: `packaging/macos/build-app.sh [out_dir] [--register]` builds
  `Domcast.app` (Info.plist declares the exported UTI `dev.domcast.dcast` for
  `.dcast` / `application/x-dcast` and claims it as Owner/Viewer). Quick Look:
  `packaging/macos/QUICKLOOK.md` (design + exact steps, not built: needs signing).
- **Windows**: `packaging/windows/domcast.reg` (+ uninstall `.reg`) and an NSIS
  `installer.nsi`, per-user (HKCU), `.dcast` → `"…\domcast.exe" play "%1"`, with a
  WebView2 runtime check.
- **Linux**: `packaging/linux/domcast.desktop` (`Exec=domcast play %f`),
  `domcast-mime.xml` (`application/x-dcast`, glob `*.dcast` + magic `DCAST\x01\x00\x00`),
  `install.sh [--uninstall]` (per-user, `xdg-mime default`).

## Platform status

| | macOS (arm64, macOS 26.1) | Windows | Linux |
|---|---|---|---|
| builds | ✅ `cargo build --release` | ✅ `cargo check --target x86_64-pc-windows-msvc` only (no link, no run) | ❌ not checked (GTK `-sys` crates need system pkg-config files) |
| window opens, plays | ✅ verified (window screenshots during autoplay) | untested | untested |
| drag-and-drop | handler tested: unit test of the drop filter, plus an end-to-end swap through the event loop's drop event with snapshot (`--drop-after-load`). **Manual drag not automated.** | untested | untested |
| Cmd/Ctrl+O picker | wired (menu + rfd). **Not exercised by a test** (it opens a modal dialog) | untested | untested |
| file association | ✅ `open -a Domcast.app f.dcast` (path arrives via the Apple Event, not argv). Second file into the running app opens a 2nd window. `open f.dcast` after `lsregister -f` → Domcast. Registration then undone with `lsregister -u` | `.reg`/NSIS written from docs, **untested** | `.desktop`/mime/`install.sh` syntax-checked only, **untested** |
| WebKit fidelity | ✅ side-by-side vs headless Chrome (below) | WebView2 is Chromium, so the player's Chrome behaviour applies | WebKitGTK ≈ WebKit, untested |

### WebKit fidelity (macOS WKWebView vs Chrome)

`tests/fidelity/compare.sh <out>` generates the samples (`--example make_samples`),
snapshots each in WKWebView via `--snapshot` and in headless Chrome via
`tests/fidelity/chrome-shot.mjs` at the same window size and seek time, so the PNG
pairs can be compared by eye. Covered: document and shadow-root adopted stylesheets,
shadow DOM with `<slot>`, a modal `<dialog>` + `::backdrop`, an `@font-face` web font
from the asset pack, a PNG `<img>`, a CSS `background` PNG, an SVG `<img>`, CSS rule
insert/delete over time, adopted-sheet `replace`, text/attr mutations, form inputs,
and element scroll.

Results: both engines render the same. The only differences are native form controls
(select, search-field clear button, password dots, range thumb), scrollbar visibility
(Chrome headless hides them), and sub-pixel text metrics. Two player bugs were found
and fixed in `packages/player`. Both affected Chrome as well, so neither was
WebKit-specific:

1. Shadow-root adopted stylesheets were never applied. `instanceof ShadowRoot` is
   always false for nodes in the replay iframe's realm, so they were assigned to the
   document and then overwritten.
2. A captured modal `<dialog>` (it carries `open=""` from `showModal()`) replayed
   non-modal: no top layer, no `::backdrop`.

`packages/player/tests/chrome/cssom-realm.mjs` now checks both (verified to fail
without the fix).
