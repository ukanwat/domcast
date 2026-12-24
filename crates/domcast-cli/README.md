# domcast

Records web pages to `.dcast`: a recording that is still the web page. Select its text, search it,
inspect it, redact or edit it after the fact. It plays in any browser.

```sh
domcast rec demo.dcast https://example.com --duration 5s
domcast verify demo.dcast --browser
domcast inspect demo.dcast
domcast play demo.dcast
```

Recording needs Chrome or Chromium. [Site and demos](https://ukanwat.github.io/domcast/) ·
[Docs](https://ukanwat.github.io/domcast/docs/) · [Format spec](https://github.com/ukanwat/domcast/blob/main/SCHEMA.md) ·
[Prebuilt binaries](https://github.com/ukanwat/domcast/releases)

## Building it

A recent stable Rust, plus:

| Cargo feature (all on by default) | What it adds | Linux packages (Debian/Ubuntu names) |
|---|---|---|
| always | | `g++` |
| `viewer` | `play` in a native window; without it `play` uses your browser | `pkg-config libwebkit2gtk-4.1-dev` |
| `tiles` | canvas, WebGL and MSE video as VP9 (libvpx, built from source); without it, still images | `make perl libclang-dev`, and `nasm` on x86_64 |
| `stream`, `audio` | live streaming (experimental) and its sound (libopus) | `cmake` |

On a server, leave the window out: `--no-default-features --features tiles,stream,audio`. With only
`--no-default-features`, a C++ compiler is enough. On macOS you need the Xcode command line tools,
`cmake`, and on Intel `nasm`.

## Licence

MIT. `THIRD_PARTY_NOTICES.md` has the licences of everything the binary contains.
