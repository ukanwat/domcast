/**
 * Pixel tiles and synced real media for the replay, loaded lazily (`media.min.js`) only for
 * recordings that contain `tile` or `media` events.
 *
 * - `tile`: each pixel-only element (canvas, MSE/blob video) has a video track (VP9). It is decoded
 *   with WebCodecs from the last key frame at or before the playhead onto a surface canvas
 *   whose `captureStream()` plays in the element's own box: a replayed `<video>` plays it
 *   directly, a `<canvas>` gets a child `<video>` (the replay document runs no script, so a
 *   canvas there shows its children, never a bitmap). CSS (size, transforms, clipping,
 *   z-order) applies as on the live page.
 * - `media`: a `<video>`/`<audio>` whose bytes are packed plays them; its state at time t is
 *   the latest recorded state, advanced by the elapsed time while playing.
 */
import type { DcastDocument, MediaPayload, TilePayload } from "./types";

export interface MediaHost {
  doc: DcastDocument;
  assetUrls: Map<string, string>;
  byId(id: number): Node | null;
}

export interface MediaExt {
  sync(ms: number, playing: boolean, rate: number, muted: boolean): void;
  /** Resolves when every visible tile shows the frame for the last synced time. */
  settled(): Promise<void>;
  destroy(): void;
}

type Frame = TilePayload & { t: number };
type State = MediaPayload & { t: number };

/** Index of the last item with `t <= ms` (-1 if none). */
function lastAt<T extends { t: number }>(list: T[], ms: number): number {
  let lo = 0;
  let hi = list.length - 1;
  let ans = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (list[mid].t <= ms) {
      ans = mid;
      lo = mid + 1;
    } else hi = mid - 1;
  }
  return ans;
}

const HAS_WEBCODECS = typeof VideoDecoder !== "undefined";

/**
 * Decoder config for a codec string. Software decoding is preferred: it gives the same pixels
 * on every machine, and hardware decoders reject some streams (e.g. Chrome's macOS VP9 path
 * fails on small frames such as a 120x40 tile). Falls back to the default where the browser
 * has no software decoder for the codec.
 */
const configs = new Map<string, Promise<VideoDecoderConfig>>();
function decoderConfig(codec: string): Promise<VideoDecoderConfig> {
  let c = configs.get(codec);
  if (!c) {
    const sw: VideoDecoderConfig = { codec, optimizeForLatency: true, hardwareAcceleration: "prefer-software" };
    c = VideoDecoder.isConfigSupported(sw).then(
      (r) => (r.supported ? sw : { codec, optimizeForLatency: true }),
      () => ({ codec, optimizeForLatency: true }),
    );
    configs.set(codec, c);
  }
  return c;
}

class TileTrack {
  frames: Frame[] = [];
  private bytes: Array<Uint8Array | undefined> = [];
  private loaded: Promise<void> | null = null;
  private dec: VideoDecoder | null = null;
  private codec = "";
  private decIdx = -1;
  private want = -1;
  shown = -1;
  private busy = false;
  private el: Element | null = null;
  private surface: HTMLCanvasElement | null = null;
  private view: HTMLVideoElement | null = null;
  private presented = true;
  private last: VideoFrame | null = null;
  private broken = false;

  constructor(
    private readonly host: MediaHost,
    private readonly id: number,
  ) {}

  show(el: Element, idx: number): void {
    if (el !== this.el) {
      this.el = el;
      this.view = null;
      this.shown = -1;
    }
    if (idx === this.shown) return;
    this.want = idx;
    const f = this.frames[idx];
    if (f.drm) return this.placeholder("Protected video (DRM): not recorded", idx);
    if (!HAS_WEBCODECS) return this.placeholder("Video tile needs WebCodecs", idx);
    if (this.broken) return this.placeholder("Video tile could not be decoded", idx);
    // Re-attaching to a rebuilt element: the decoder already holds this frame.
    if (this.last && this.decIdx === idx && this.last.timestamp === idx) {
      this.draw(this.last);
      this.shown = idx;
      return;
    }
    void this.run();
  }

  private load(): Promise<void> {
    if (!this.loaded) {
      this.loaded = Promise.all(
        this.frames.map(async (f, i) => {
          const url = f.a ? this.host.assetUrls.get(f.a) : undefined;
          if (url) this.bytes[i] = new Uint8Array(await (await fetch(url)).arrayBuffer());
        }),
      ).then(() => undefined);
    }
    return this.loaded;
  }

  private async run(): Promise<void> {
    if (this.busy) return;
    this.busy = true;
    try {
      await this.load();
      const idx = this.want;
      let k = idx;
      while (k > 0 && !this.frames[k].key) k--;
      if (!this.dec || this.dec.state === "closed" || this.decIdx < k - 1 || this.decIdx >= idx) {
        this.dec?.close();
        this.dec = new VideoDecoder({
          output: (vf) => this.output(vf),
          error: (e) => {
            // Never a silently empty element: say so, and show it in the element's box.
            this.dec = null;
            this.broken = true;
            console.error(`domcast: pixel tile of node ${this.id} (${this.codec}) failed to decode: ${e.message}`);
            if (this.el) this.placeholder("Video tile could not be decoded", this.want);
          },
        });
        this.codec = "";
        this.decIdx = k - 1;
      }
      for (let i = this.decIdx + 1; i <= idx; i++) {
        const f = this.frames[i];
        const data = this.bytes[i];
        if (!data) continue;
        if (f.key && f.codec && f.codec !== this.codec) {
          this.codec = f.codec;
          this.dec.configure(await decoderConfig(f.codec));
        }
        if (!this.codec) continue;
        this.dec.decode(new EncodedVideoChunk({ type: f.key ? "key" : "delta", timestamp: i, data }));
      }
      this.decIdx = idx;
    } catch {
      this.dec = null;
    } finally {
      this.busy = false;
    }
    if (this.want !== this.decIdx) void this.run();
  }

  private output(vf: VideoFrame): void {
    if (vf.timestamp !== this.want) {
      vf.close();
      return;
    }
    this.last?.close();
    this.last = vf;
    this.draw(vf);
    this.shown = this.want;
  }

  /** The surface's 2D context (sized `w`x`h`), shown in the element's box. */
  private ctx(w: number, h: number): CanvasRenderingContext2D | null {
    const el = this.el;
    if (!el) return null;
    const s = (this.surface ??= document.createElement("canvas"));
    if (s.width !== w || s.height !== h) {
      s.width = w;
      s.height = h;
    }
    if (!this.view && typeof s.captureStream === "function") {
      let v = el as HTMLVideoElement;
      if (el.localName !== "video") {
        v = el.ownerDocument.createElement("video");
        v.setAttribute("data-dc-tile", "");
        el.appendChild(v);
      }
      // A tile is pixels, not a media element the viewer uses: inert in every engine. (WebKit
      // still draws its controls bar: it exposes controls on any video in a document that
      // cannot run script, which a replay never can.)
      v.removeAttribute("controls");
      v.muted = v.playsInline = v.disablePictureInPicture = true;
      v.srcObject = s.captureStream();
      v.play().catch(() => {});
      this.view = v;
    }
    const v = this.view;
    if (v && v !== el) {
      // Sized to the recorded content box (key frames carry it).
      let box: [number, number] | undefined;
      for (let i = Math.max(0, this.want); i >= 0 && !box; i--) box = this.frames[i].box;
      // A block child: the canvas's base CSS indents its fallback line box out of view, and a
      // block is in no line box (the canvas is overflow:hidden, so its baseline stays its bottom).
      const css = "display:block!important;object-fit:fill;pointer-events:none;" +
        (box ? `width:${box[0]}px;height:${box[1]}px` : "width:100%;height:100%");
      if (v.style.cssText !== css) v.style.cssText = css;
    }
    return s.getContext("2d");
  }

  private draw(vf: VideoFrame): void {
    const c = this.ctx(vf.displayWidth, vf.displayHeight);
    if (!c) return;
    c.drawImage(vf, 0, 0);
    this.present();
  }

  /** Marks the frame pending until the element's video shows it. */
  private present(): void {
    const v = this.view;
    if (v && typeof v.requestVideoFrameCallback === "function") {
      this.presented = false;
      v.requestVideoFrameCallback(() => {
        this.presented = true;
      });
    }
  }

  private placeholder(text: string, idx: number): void {
    const f = this.frames[idx];
    const c = this.ctx(Math.max(2, f.w), Math.max(2, f.h));
    if (c) {
      const { width: w, height: h } = c.canvas;
      c.fillStyle = "#1b1b1f";
      c.fillRect(0, 0, w, h);
      c.fillStyle = "#e6e6e6";
      c.font = `${Math.max(10, Math.round(h / 14))}px system-ui, sans-serif`;
      c.textAlign = "center";
      c.textBaseline = "middle";
      c.fillText(text, w / 2, h / 2, w * 0.9);
      this.present();
    }
    this.shown = idx;
  }

  settled(): boolean {
    return this.want < 0 || !this.el || (this.shown === this.want && this.presented);
  }

  destroy(): void {
    this.last?.close();
    try {
      this.dec?.close();
    } catch {
      // already closed
    }
  }
}

export function create(host: MediaHost): MediaExt {
  const tiles = new Map<string, TileTrack>();
  const media = new Map<string, State[]>();
  const kfs: Array<{ t: number; epoch: number }> = [];
  let indexed = 0;

  const index = (): void => {
    const events = host.doc.events;
    for (; indexed < events.length; indexed++) {
      const [t, code, p] = events[indexed];
      if (code === "kf") kfs.push({ t, epoch: p.epoch });
      else if (code === "tile") {
        const key = `${p.epoch}:${p.id}`;
        let tr = tiles.get(key);
        if (!tr) tiles.set(key, (tr = new TileTrack(host, p.id)));
        tr.frames.push({ ...p, t });
      } else if (code === "media") {
        const key = `${p.epoch}:${p.id}`;
        let list = media.get(key);
        if (!list) media.set(key, (list = []));
        list.push({ ...p, t });
      }
    }
  };

  const syncMedia = (el: HTMLMediaElement, s: State | undefined, ms: number, playing: boolean, rate: number, muted: boolean): void => {
    if (!s) {
      if (!el.paused) el.pause();
      return;
    }
    const r = s.r ?? 1;
    let want = s.p ? s.ct : s.ct + ((ms - s.t) / 1000) * r;
    if (Number.isFinite(el.duration)) want = Math.min(want, el.duration);
    const run = playing && !s.p && s.k !== "ended";
    el.muted = muted || !!s.muted;
    if (s.vol !== undefined) el.volume = Math.max(0, Math.min(1, s.vol));
    if (r > 0) el.playbackRate = r * rate;
    // Paused: exact frame; playing: let the element run, correct only real drift.
    if (Math.abs(el.currentTime - want) > (run ? 0.3 : 0.02)) {
      try {
        el.currentTime = want;
      } catch {
        // metadata not loaded yet; next sync retries
      }
    }
    if (run && el.paused) el.play().catch(() => {});
    else if (!run && !el.paused) el.pause();
  };

  return {
    sync(ms, playing, rate, muted) {
      index();
      const k = lastAt(kfs, ms);
      if (k < 0) return;
      const epoch = kfs[k].epoch;
      for (const [key, tr] of tiles) {
        const [e, id] = key.split(":").map(Number);
        if (e !== epoch) continue;
        const el = host.byId(id);
        // The first capture lands a few frames after the keyframe that made the element a
        // target; until then it is the best (and only) knowledge of its pixels.
        const idx = Math.max(0, lastAt(tr.frames, ms));
        if (el && el.nodeType === 1) tr.show(el as Element, idx);
      }
      for (const [key, list] of media) {
        const [e, id] = key.split(":").map(Number);
        const el = e === epoch ? (host.byId(id) as HTMLMediaElement | null) : null;
        if (el && typeof el.play === "function") syncMedia(el, list[lastAt(list, ms)], ms, playing, rate, muted);
      }
    },
    settled() {
      return new Promise<void>((resolve) => {
        const start = performance.now();
        const poll = (): void => {
          let done = true;
          for (const tr of tiles.values()) if (!tr.settled()) done = false;
          if (done || performance.now() - start > 5000) resolve();
          else setTimeout(poll, 10);
        };
        poll();
      });
    },
    destroy() {
      for (const tr of tiles.values()) tr.destroy();
      tiles.clear();
    },
  };
}

(globalThis as unknown as { domcastMedia?: { create: typeof create } }).domcastMedia = { create };
