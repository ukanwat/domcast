# domcast-tiles

Pixel tiles: the one place a domcast recording uses pixels. Elements whose truth is pixels are recorded as a video track per element:

- canvas 2D and WebGL;
- `<video>` with a `blob:`/MediaSource source or no source.

Everything else stays DOM. A `<video>`/`<audio>` with a fetchable source keeps its real bytes and plays in sync from `media` events (SCHEMA §4.2).

## The seam

`TileCapture` is sans-IO, like `RecorderEngine`. The engine hook in `domcast-cdp/src/engine/core.rs` is small and separate:

| Engine moment | Call |
|---|---|
| A state was accepted (keyframe or diff) | `set_targets(opaque elements of the top document, isolated world, dpr, scrollbar)` |
| A keyframe was emitted at `t` | `on_keyframe(t)`: every track re-keys at `t` |
| `Page.screencastFrame` | `on_frame(params)` |
| `tick` | `tick()` |
| A `Followup::Tile(f)` result | `on_response(f, result)` |
| After each of these | `take_frames()` → assets `tile:<sha16>` (`video/x-dcast-tile`) + `tile` events |

The encoder is injected (`EncoderFactory`). Natively it is `vp9::Vp9`. Without the `vp9` feature the crate builds for `wasm32` and the host (for example the extension, with WebCodecs `VideoEncoder`) passes its own encoder to `RecorderEngine::enable_tiles`.

## Capture

1. `Page.startScreencast` runs only while pixel elements exist. It is the engine's own compositor output, so WebGL with `preserveDrawingBuffer: false`, tainted canvases and MSE video all work, and no page JS reads pixels. Each frame is acked at once; while busy only the newest frame is kept, at most `fps` (30) per second.
2. Per frame: `DOM.getBoxModel` (content quad) for each target, then `Page.getLayoutMetrics`. A quad read after the frame is shifted by the scroll delta between the frame (its metadata) and the read, so scrolling never smears a tile.
3. The visible part of the content box is copied into the element's persistent buffer. Parts scrolled out of view keep their last pixels. Unchanged buffers are skipped (hash). Changed ones are encoded.
4. **DPR > 1:** the screencast is composited in DIPs (downscaled). There it only detects change. The pixels come from one full-viewport `Page.captureScreenshot` (device pixels, a copy of the current surface), cropped per element. A `clip` is not used: Chrome implements it by transiently changing the viewport, which other observers (a user's real tab) can see. Screenshots whose scale is not the device scale (another client capturing at the same moment) are retried, up to 3 times.
5. Key frames come at every engine keyframe and at least every 2 s, so seeks and stream joins decode at most 2 s of frames.
6. **Protected media:** for video targets, `!!this.mediaKeys` is checked in the isolated world (media state; nothing is serialized). Protected video is announced once as `drm: true` with its box, and players show a labelled placeholder.

## Encode: VP9 (libvpx, vendored)

Choice by principle: **royalty-free first**, then quality per CPU. H.264 is out: OpenH264 built from source is not covered by Cisco's binary patent licence, which an MIT project cannot ship. The royalty-free candidates were AV1 (`rav1e`, pure Rust) and VP9 (`vp9-sys`, libvpx built from vendored source).

**Codec level.** The same raw tile frames, captured from the fixture pages, were encoded by each encoder on one thread (so wall time = encode CPU), with a key frame every 60 frames. They were decoded with ffmpeg (BT.601) and compared with the source frames (luma SSIM, 8×8 windows). H.264 is the reference that was replaced.

| track | encoder | setting | KB/frame | encode ms/frame | SSIM mean / min |
|---|---|---|---|---|---|
| canvas 2D 480×300 | H.264 (ref.) | QP 26 | 1.9 | 0.89 | 0.992 / 0.990 |
| | **VP9** | **cpu-used 6, cq 24** | **2.4** | **1.31** | **0.992 / 0.990** |
| | VP9 | cpu-used 8, cq 24 | 2.7 | 0.85 | 0.992 / 0.990 |
| | VP9 | cpu-used 8, cq 30 | 1.9 | 0.76 | 0.990 / 0.986 |
| | AV1 | speed 10, q 80 | 2.2 | 22.2 | 0.987 / 0.984 |
| | AV1 | speed 10, q 120 | 1.2 | 17.7 | 0.979 / 0.975 |
| canvas 2D 960×600 (DPR 2) | H.264 (ref.) | QP 26 | 5.6 | 3.97 | 0.995 / 0.994 |
| | **VP9** | **cpu-used 6, cq 24** | **6.3** | **4.75** | **0.995 / 0.994** |
| | VP9 | cpu-used 8, cq 24 | 7.0 | 3.46 | 0.995 / 0.994 |
| | AV1 | speed 10, q 80 | 4.5 | 47.2 | 0.993 / 0.991 |
| | AV1 | speed 10, q 120 | 2.5 | 51.3 | 0.990 / 0.987 |
| MSE video 480×270 | H.264 (ref.) | QP 26 | 2.7 | 0.49 | 0.986 / 0.984 |
| | **VP9** | **cpu-used 6, cq 24** | **4.0** | **1.17** | **0.991 / 0.986** |
| | VP9 | cpu-used 8, cq 30 | 3.2 | 0.74 | 0.985 / 0.975 |
| | AV1 | speed 10, q 80 | 5.4 | 12.2 | 0.983 / 0.979 |
| | AV1 | speed 10, q 120 | 3.3 | 11.3 | 0.966 / 0.959 |
| WebGL 400×400 | H.264 (ref.) | QP 26 | 1.1 | 0.48 | 0.996 / 0.994 |
| | **VP9** | **cpu-used 6, cq 24** | **1.7** | **0.87** | **0.997 / 0.995** |
| | AV1 | speed 10, q 80 | 2.4 | 11.1 | 0.991 / 0.987 |
| | AV1 | speed 10, q 120 | 1.3 | 9.3 | 0.986 / 0.977 |

**Why not AV1 (rav1e).**
- At its fastest preset rav1e costs 10–25× VP9's CPU per frame (12–51 ms for one tile). At DPR 2 a single animating tile cannot keep 30 fps on one core.
- At equal bytes its quality is lower than VP9's.
- In low-latency mode it still holds back 4 frames before emitting a packet, with or without scene-detection lookahead. Tiles would lag live, and the last frames before content stops changing would never come out without flushing, which ends the stream.

**Why VP9 at cpu-used 6, cq 24.**
- Constant quality (`VPX_Q`): bytes follow content and no frame is dropped.
- No output delay (`g_lag_in_frames = 0`).
- It is the lowest-cost setting whose minimum per-frame SSIM stays ≥ 0.985 on every track. cq 27 falls to 0.982 on video, and the end-to-end path adds the screencast's JPEG loss on top.
- Against cpu-used 8 it is 10% fewer bytes and higher SSIM, for +0.4 ms per 480×300 frame.

**Colour.** RGB→I420 is BT.601 limited range (`rgb_to_i420`), and the bitstream says so. Chrome's `VideoDecoder` takes the colour space from the codec string, not the VP9 bitstream, so the string is the full form `vp09.00.<level>.08.01.06.06.06.00`. Without it Chrome converts with BT.709 and colours shift visibly (SSIM 0.96 on video).

**Decode support.**
- Headless Chrome 158 WebCodecs decodes the VP9 tiles end to end (table below).
- `isConfigSupported` is true for the full VP9 string.
- rav1e's AV1 also decoded (30/30 frames) under `av01.0.31M.08`, `av01.0.04M.08` and the full form.
- Safari's WebCodecs `VideoDecoder` supports VP9 and H.264. AV1 came later and depends on hardware AV1 decode (not verified here). Firefox's WebCodecs supports VP9.

**Build and size.** The vendored libvpx build runs libvpx's own `configure` and `make`. It needs a C compiler, `sh`, GNU make, perl and libclang (bindgen), plus `nasm` on x86_64. Stripped size added by each encoder, linked into a minimal binary:

| encoder | added |
|---|---|
| H.264 (OpenH264) | +554 KB |
| VP9 (libvpx) | +942 KB |
| AV1 (rav1e) | +1,345 KB |

The `domcast` CLI release binary is 14.77 MB without tiles, 15.81 MB with H.264 tiles and 16.19 MB with VP9 tiles (+1.42 MB).

## Replay and verify

- **Shipping:** the player core loads `media.min.js` (tiles + synced media) from next to itself, only for recordings that need it. A site must ship both files together. A player build without tile support ignores `tile` events, so canvases and videos replay as empty boxes. An all-black WebGL replay was exactly this: the stored tiles were correct, and the viewer's `player.min.js` had no tile support.
- **Loud failure:** if `media.min.js` can't be loaded, or a tile can't be decoded, the player logs a `console.error`. A tile that can't be decoded shows a labelled placeholder in the element's box.
- **Software decoding is preferred** (`hardwareAcceleration: "prefer-software"` where supported). It gives the same pixels on every machine, and hardware decoders reject some streams: Chrome's macOS VP9 path failed on a 120×40 tile.
- **`domcast verify --browser` checks tile pixels.** It samples up to two instants (middle and last frame) for each of up to four tracks, and compares the replayed element against the recorded frame. The reference is the tile track decoded natively (libvpx), i.e. the pixels captured from the live page.
  - Content lying over the element is hidden for the check, so only the element's own pixels count. Ancestor effects (`opacity`, `filter`, `mix-blend-mode`) are neutralised too: the recorded pixels already contain them, as the composited result. Otherwise a stats panel in an `opacity: 0.9` box would blend over the hidden page and fail (three.js "Littlest Tokyo": diff 18 before, 0.6 after).
  - A region passes at SSIM ≥ 0.90 and mean abs luma diff ≤ 6. An all-black replay of a mostly-dark WebGL scene measured SSIM 0.83 and diff 11; correct replays measure 0.999–1.0 and diff ≤ 0.5.
- **`--player <player.min.js>`** verifies with the bundle a site actually ships; a `media.min.js` next to it is included.

## Measured end to end (`DOMCAST_TILES=1 cargo test -p domcast-cdp --release --test tiles`)

Live screenshot vs replay at the same instant (3 marks, then a backward re-seek). Values are SSIM per element region, luma, 8×8 windows. Chrome 158, headless, 800×600, VP9 cpu-used 6, cq 24.

| page | DPR | SSIM | bytes/s per tile | host CPU (decode + crop + encode) |
|---|---|---|---|---|
| canvas 2D 480×300 | 1 | 0.990–0.993 | 49 KB/s | 3.3% of a core |
| canvas 2D 480×300 | 2 | 0.994–0.996 | 99 KB/s | 7.0% |
| WebGL cube 400×400 | 1 | 0.996–0.997 | 34 KB/s | 3.0% |
| MSE video 480×270 | 1 | 0.989–0.992 | 77 KB/s | 3.5% |
| real-src mp4 (`media` sync, no tile) | 1 | 1.0000 | 0 | 0 |
| EME (ClearKey) video | 1 | placeholder | 0 | ~0 |

Chrome-side cost, measured as process-tree CPU (`SystemInfo.getProcessInfo`) on the animating canvas page: the screencast adds ~7% of a core. At DPR 2 the device-pixel screenshots add ~77% at 52/s uncapped (≈45% at the default 30 fps cap) while the element animates. A static element costs nothing. The codec does not change these numbers.
