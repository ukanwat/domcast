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
| After each of these | `take_frames()` → assets `tile:<sha16>` (`video/h264`) + `tile` events |

The encoder is injected (`EncoderFactory`). Natively it is `h264::OpenH264`. Without the `h264` feature the crate builds for `wasm32` and the host (for example the extension, with WebCodecs `VideoEncoder`) passes its own encoder to `RecorderEngine::enable_tiles`.

## Capture

1. `Page.startScreencast` runs only while pixel elements exist. It is the engine's own compositor output, so WebGL with `preserveDrawingBuffer: false`, tainted canvases and MSE video all work, and no page JS reads pixels. Each frame is acked at once; while busy only the newest frame is kept, at most `fps` (30) per second.
2. Per frame: `DOM.getBoxModel` (content quad) for each target, then `Page.getLayoutMetrics`. A quad read after the frame is shifted by the scroll delta between the frame (its metadata) and the read, so scrolling never smears a tile.
3. The visible part of the content box is copied into the element's persistent buffer. Parts scrolled out of view keep their last pixels. Unchanged buffers are skipped (hash). Changed ones are encoded.
4. **DPR > 1:** the screencast is composited in DIPs (downscaled). There it only detects change. The pixels come from one full-viewport `Page.captureScreenshot` (device pixels, a copy of the current surface), cropped per element. A `clip` is not used: Chrome implements it by transiently changing the viewport, which other observers (a user's real tab) can see. Screenshots whose scale is not the device scale (another client capturing at the same moment) are retried, up to 3 times.
5. Key frames come at every engine keyframe and at least every 2 s, so seeks and stream joins decode at most 2 s of frames.
6. **Protected media:** for video targets, `!!this.mediaKeys` is checked in the isolated world (media state; nothing is serialized). Protected video is announced once as `drm: true` with its box, and players show a labelled placeholder.

## Encode: why H.264 (OpenH264)

- **Plays everywhere:** constrained-baseline H.264 is the one codec every WebCodecs `VideoDecoder` (Chrome, Edge, Safari, Firefox) decodes, in hardware where available. VP8/VP9/AV1 decoders are not universal in Safari, and pure-Rust encoders for them are far slower.
- **Builds anywhere with no new system deps:** the `openh264` crate compiles Cisco's encoder from source with the system C++ compiler, at about 0.7 ms per 320×240 frame.
- **Rate control off** (OpenH264's fixed QP 26): constant quality. Bytes follow content (a static or simple tile costs little), quality never dips when content gets busy, and no frame is skipped (a skipped last frame would leave a stale tile). Measured against bitrate targets: 3 bits/pixel/s scored SSIM 0.972 on MSE video; QP 26 scored 0.986 at similar bytes and halved WebGL's bytes.
- **Note:** OpenH264 compiled from source is not covered by Cisco's binary patent licence. The bitstream is standard H.264; a host can inject another encoder.

## Measured (`DOMCAST_TILES=1 cargo test -p domcast-cdp --release --test tiles`)

Live screenshot vs replay at the same instant (3 marks, then a backward re-seek). Values are SSIM per element region, luma, 8×8 windows. Chrome 158, headless, 800×600.

| page | DPR | SSIM | bytes/s per tile | host CPU (decode+crop+encode) |
|---|---|---|---|---|
| canvas 2D 480×300 | 1 | 0.991–0.993 | 37 KB/s | 3.5% of a core |
| canvas 2D 480×300 | 2 | 0.994–0.996 | 50 KB/s | 8% |
| WebGL cube 400×400 | 1 | 0.996–0.997 | 21 KB/s | 2.5% |
| MSE video 480×270 | 1 | 0.985–0.987 | 48 KB/s | 2.1% |
| real-src mp4 (`media` sync, no tile) | 1 | 1.0000 | 0 | 0 |
| EME (ClearKey) video | 1 | placeholder | 0 | ~0 |

Chrome-side cost, measured as process-tree CPU (`SystemInfo.getProcessInfo`) on the animating canvas page: the screencast adds ~7% of a core. At DPR 2 the device-pixel screenshots add ~77% at 52/s uncapped (≈45% at the default 30 fps cap) while the element animates. A static element costs nothing.
