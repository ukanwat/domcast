/**
 * Pixels and synced real media for the replay, loaded lazily (`media.min.js`) only for
 * recordings that need it (`needsMedia`: pixels, media, audio tracks, recorded animations and
 * transitions; for the file player also the state in rare-state.ts).
 *
 * - Pixels in a replay are shown as images: every pixel-only element (canvas, MSE/blob video)
 *   gets its frame as its own background (content box, `!important`), so CSS (size, transforms,
 *   clipping, z-order) applies as on the live page and no media UI can appear in any engine (the
 *   replay document runs no script, and WebKit exposes media controls on any <video> there).
 *   `can` frames are PNG assets. `tile` frames are a VP9 track, decoded with WebCodecs from the
 *   last key frame at or before the playhead and encoded losslessly (PNG) off the main thread, in
 *   a Worker (in-thread if the page forbids blob workers). A new frame replaces the old one only
 *   once its image is decoded, so there is never a blank frame in between; while playing, the
 *   next frames are decoded ahead.
 * - `media`: a `<video>`/`<audio>` whose bytes are packed plays them; its state at time t is
 *   the latest recorded state, advanced by the elapsed time while playing. A replayed `<video>`
 *   is an `<img>` (pixels are images): a host-side `<video>` plays the file (and its sound), and
 *   each frame it shows becomes the image's `src`, so `object-fit` and its recorded box styles
 *   (`vstyle`) apply as they did to the video.
 * - CSS transitions: the replay starts none of its own (a transition starts from the style before
 *   a change, which a seek never had). Each recorded one (values and timing from the engine) runs
 *   as a Web Animation on its element, at `t - start` for every t in it: playback and seek alike.
 */
import { createLiveMedia, type LiveMediaStats } from "./live-media";
import { applySizes, applyTopLayer } from "./rare-state";
import type { AudioTrack, DcastDocument, DcastEvent, MediaPayload, Transition } from "./types";

export interface MediaHost {
  doc: DcastDocument;
  assetUrls: Map<string, string>;
  byId(id: number): Node | null;
  /** The replay's animations, finished ones included (getAnimations() drops those). */
  anims(): Animation[];
  /** A live stream: its media track (tile frames, sound, in capture order), played as
   *  real-time tracks (`live-media.ts`). */
  live?: DcastEvent[];
  /** Live: the nodes of the document still on screen while the next one is built. */
  leaving?(): Map<number, Node> | undefined;
}

export interface MediaExt {
  sync(ms: number, playing: boolean, rate: number, muted: boolean): void;
  /** Resolves when every pixel element and video the last sync touched shows its frame for that
   *  time; rejects (`nodes`: their ids) if any can't be shown. Never on a timer. */
  settled(): Promise<void>;
  destroy(): void;
  /** Live: events or assets landed; decode and play what is new. */
  pump?(): void;
  /** Live: tile and sound playback counters. */
  stats?(): LiveMediaStats;
  /** Recorded state most files don't have, for the file player (see rare-state.ts). */
  top: typeof applyTopLayer;
  boxes: typeof applySizes;
}

/** One frame of an element's pixels: a PNG asset (`can`) or a coded VP9 frame (`tile`). */
interface Frame {
  t: number;
  /** Asset hash. */
  a?: string;
  /** `tile` only. */
  tile?: boolean;
  key?: boolean;
  codec?: string;
  drm?: boolean;
  w: number;
  h: number;
}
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

/** A media element's playback rate, within what browsers play (they throw outside it; `sync`
 *  corrects the drift). */
const setRate = (el: HTMLMediaElement, r: number): void => {
  el.playbackRate = Math.max(0.0625, Math.min(16, r));
};

const HAS_CODEC = typeof VideoDecoder !== "undefined" && typeof OffscreenCanvas !== "undefined";
/** Frames decoded ahead of the playhead while playing. */
const AHEAD = 3;

type CodecIn = { id: number; frames?: Array<{ key?: boolean; codec?: string; data?: ArrayBuffer }>; idx?: number };
type CodecOut = { id: number; idx?: number; blob?: Blob; err?: string };

/**
 * Decodes tile tracks and encodes the requested frames as PNG. Self-contained (it runs as a
 * Worker's whole source): `post` sends results, the returned function takes requests.
 * Software decoding is preferred: it gives the same pixels on every machine, and hardware
 * decoders reject some streams (e.g. Chrome's macOS VP9 path fails on a 120x40 tile). A software
 * decoder outputs each frame as it is decoded; a hardware one may hold the last frame until more
 * input, so with one each request ends with a flush, which emits every frame decoded (the next
 * chunk must then be a key frame). Either way a request ends in its frame or an error.
 */
function tileCodec(post: (m: CodecOut) => void): (m: CodecIn) => void {
  type Track = { frames: NonNullable<CodecIn["frames"]>; dec?: VideoDecoder; codec: string; sw?: boolean; at: number; out: VideoFrame[]; wake?: () => void; q: number[]; busy?: boolean; failed?: string };
  const tracks = new Map<number, Track>();
  const frameOf = async (tr: Track, idx: number): Promise<VideoFrame | undefined> => {
    for (;;) {
      if (tr.failed) return;
      const vf = tr.out.shift();
      if (vf) {
        if (vf.timestamp === idx) return vf;
        vf.close();
        continue;
      }
      // Flushed: every frame is out, and this one is not among them.
      if (!tr.sw) return;
      await new Promise<void>((r) => (tr.wake = r));
    }
  };
  const run = async (id: number, tr: Track): Promise<void> => {
    tr.busy = true;
    while (tr.q.length) {
      const idx = tr.q.shift()!;
      try {
        if (!tr.frames[idx].data) throw new Error("its bytes are not in the file");
        let k = idx;
        while (k > 0 && !tr.frames[k].key) k--;
        if (!tr.dec || tr.dec.state === "closed" || tr.at < k - 1 || tr.at >= idx) {
          tr.dec?.close();
          tr.dec = new VideoDecoder({ output: (vf) => (tr.out.push(vf), tr.wake?.()), error: (e) => ((tr.failed = e.message), tr.wake?.()) });
          tr.codec = "";
          tr.at = k - 1;
        }
        for (let i = tr.at + 1; i <= idx; i++) {
          const f = tr.frames[i];
          if (f.key && f.codec && f.codec !== tr.codec) {
            tr.codec = f.codec;
            const sw: VideoDecoderConfig = { codec: f.codec, optimizeForLatency: true, hardwareAcceleration: "prefer-software" };
            tr.sw = !!(await VideoDecoder.isConfigSupported(sw).catch(() => ({ supported: false }))).supported;
            tr.dec.configure(tr.sw ? sw : { codec: f.codec, optimizeForLatency: true });
          }
          if (tr.codec && f.data) tr.dec.decode(new EncodedVideoChunk({ type: f.key ? "key" : "delta", timestamp: i, data: f.data }));
        }
        tr.at = idx;
        if (!tr.sw) {
          await tr.dec.flush();
          tr.at = -2;
        }
        const vf = await frameOf(tr, idx);
        if (tr.failed) throw new Error(tr.failed);
        if (!vf) throw new Error("the decoder gave no frame");
        const c = new OffscreenCanvas(vf.displayWidth, vf.displayHeight);
        c.getContext("2d")!.drawImage(vf, 0, 0);
        vf.close();
        post({ id, idx, blob: await c.convertToBlob({ type: "image/png" }) });
      } catch (e) {
        tr.dec = undefined;
        post({ id, idx, err: `${(e as Error).message || e}` });
      }
    }
    tr.busy = false;
  };
  return (m) => {
    if (m.frames) tracks.set(m.id, { frames: m.frames, codec: "", at: -1, out: [], q: [] });
    const tr = tracks.get(m.id);
    if (!tr || m.idx === undefined) return;
    tr.q.push(m.idx);
    if (!tr.busy) void run(m.id, tr);
  };
}

/** The tile codec, in a Worker when the page allows one, else in this thread (same code). */
function codecPort(onResult: (m: CodecOut) => void): (m: CodecIn) => void {
  try {
    const src = `const h=(${tileCodec})(m=>postMessage(m));onmessage=e=>h(e.data)`;
    const w = new Worker(URL.createObjectURL(new Blob([src], { type: "text/javascript" })));
    let ok = false;
    const local = tileCodec(onResult);
    const queued: CodecIn[] = [];
    w.onmessage = (e) => {
      ok = true;
      onResult(e.data);
    };
    // A page CSP that forbids blob: workers fails the worker: run the same code here instead.
    w.onerror = () => {
      if (ok) return;
      w.terminate();
      send = (m) => local(m);
      for (const m of queued) local(m);
    };
    // Copied, not transferred: a fallback replays the queue here.
    let send = (m: CodecIn): void => {
      queued.push(m);
      w.postMessage(m);
    };
    return (m) => send(m);
  } catch {
    const local = tileCodec(onResult);
    return (m) => local(m);
  }
}

/** Sets `url` as `el`'s pixels (re-applied each sync: recorded style mutations replace it). */
function paint(el: Element, url: string): void {
  const st = (el as HTMLElement).style;
  if (!st) return;
  // A replayed <video> is an <img>: one without an image draws as a missing image. Its pixels
  // are its background, so its image is a transparent pixel.
  if (el.localName === "img" && !el.getAttribute("src")) el.setAttribute("src", "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7");
  const v = `url("${url}") 0 0/100% 100% no-repeat content-box`;
  if (st.getPropertyValue("background-image").indexOf(url) < 0) st.setProperty("background", v, "important");
}

/** sRGB transfer: value to linear light (table), and back. */
const LIN = Array.from({ length: 256 }, (_, i) => (i /= 255) <= 0.04045 ? i / 12.92 : ((i + 0.055) / 1.055) ** 2.4);
const enc = (v: number): number => Math.round(255 * (v <= 0.0031308 ? 12.92 * Math.max(0, v) : 1.055 * Math.min(1, v) ** (1 / 2.4) - 0.055));

/** Red, green, blue chromaticities (CIE xy) of a video colour space's primaries (white D65). */
const PRIMARIES: Record<string, number[]> = {
  smpte170m: [0.63, 0.34, 0.31, 0.595, 0.155, 0.07],
  smpte240m: [0.63, 0.34, 0.31, 0.595, 0.155, 0.07],
  bt470bg: [0.64, 0.33, 0.29, 0.6, 0.15, 0.06],
  bt2020: [0.708, 0.292, 0.17, 0.797, 0.131, 0.046],
};

/** Linear RGB-to-RGB matrix (row-major) from `primaries` to sRGB, or null when they are sRGB's. */
function gamut(primaries: string): number[] | null {
  const p = PRIMARIES[primaries];
  if (!p) return null;
  // RGB -> XYZ for chromaticities `c` and white D65: columns xyz/y scaled so white maps to white.
  const toXYZ = (c: number[]): number[] => {
    const cols = [0, 2, 4].map((i) => [c[i] / c[i + 1], 1, (1 - c[i] - c[i + 1]) / c[i + 1]]);
    const w = [0.3127 / 0.329, 1, (1 - 0.3127 - 0.329) / 0.329];
    const s = solve3(cols, w);
    return [0, 1, 2].flatMap((r) => [0, 1, 2].map((k) => cols[k][r] * s[k]));
  };
  const a = toXYZ(p), b = inv3(toXYZ([0.64, 0.33, 0.3, 0.6, 0.15, 0.06]));
  return [0, 1, 2].flatMap((r) => [0, 1, 2].map((k) => b[r * 3] * a[k] + b[r * 3 + 1] * a[3 + k] + b[r * 3 + 2] * a[6 + k]));
}
function inv3(m: number[]): number[] {
  const [a, b, c, d, e, f, g, h, i] = m;
  const A = e * i - f * h, B = f * g - d * i, C = d * h - e * g, det = a * A + b * B + c * C;
  return [A, c * h - b * i, b * f - c * e, B, a * i - c * g, c * d - a * f, C, b * g - a * h, a * e - b * d].map((v) => v / det);
}
/** Solves cols · s = w (3 column vectors). */
function solve3(cols: number[][], w: number[]): number[] {
  const m = inv3([0, 1, 2].flatMap((r) => cols.map((c) => c[r])));
  return [0, 1, 2].map((r) => m[r * 3] * w[0] + m[r * 3 + 1] * w[1] + m[r * 3 + 2] * w[2]);
}

class PixelTrack {
  frames: Frame[] = [];
  /** Decoded images ready to show, by frame index (object URLs this track made, except `can`). */
  private ready = new Map<number, string>();
  private asked = new Set<number>();
  private want = -1;
  private shown = -1;
  private el: Element | null = null;
  private sent: Promise<void> | null = null;
  private broken = "";
  /** Frames that could not be shown (a placeholder stands in), and who waits for the frame. */
  private bad = new Set<number>();
  private waiters: Array<() => void> = [];

  constructor(
    private readonly host: MediaHost,
    readonly id: number,
    private readonly codec: () => (m: CodecIn) => void,
  ) {}

  show(el: Element, idx: number, playing: boolean): void {
    this.el = el;
    this.want = idx;
    const url = this.ready.get(idx);
    if (url) {
      paint(el, url);
      this.shown = idx;
    }
    if (url === undefined) this.ask(idx);
    // Playing: the next frames, so each is ready by its time.
    if (playing) for (let i = idx + 1; i <= idx + AHEAD && i < this.frames.length; i++) this.ask(i);
  }

  private ask(idx: number): void {
    if (this.asked.has(idx)) return;
    this.asked.add(idx);
    const f = this.frames[idx];
    if (!f.tile) {
      const url = f.a && this.host.assetUrls.get(f.a);
      if (url) void this.decoded(idx, url);
      // (A live stream's may still be on the way.) A file without the bytes can't show it.
      else if (!this.host.live) this.result({ id: this.id, idx, err: "its image is not in the file" });
      return;
    }
    const why = f.drm ? "Protected video (DRM): not recorded" : !HAS_CODEC ? "Video tile needs WebCodecs" : this.broken;
    // Protected media is recorded as such (no pixels exist); the others are this player's failure.
    if (why && !f.drm) this.bad.add(idx);
    if (why) return void this.placeholder(why, idx);
    this.sent ??= Promise.all(
      this.frames.map(async (fr) => {
        const u = fr.a && this.host.assetUrls.get(fr.a);
        return { key: fr.key, codec: fr.codec, data: u ? await (await fetch(u)).arrayBuffer() : undefined };
      }),
    ).then((frames) => this.codec()({ id: this.id, frames }));
    void this.sent.then(() => this.codec()({ id: this.id, idx }), (e) => this.result({ id: this.id, idx, err: String(e) }));
  }

  /** A codec result for this track. */
  result(m: CodecOut): void {
    if (m.idx === undefined) return;
    if (m.blob) return void this.decoded(m.idx, URL.createObjectURL(m.blob));
    this.bad.add(m.idx);
    // Never a silently empty element: say so, and show it in the element's box.
    this.broken = "Video tile could not be decoded";
    console.error(`domcast: pixel tile of node ${this.id} failed to decode: ${m.err}`);
    void this.placeholder(this.broken, m.idx);
  }

  /** Shows `url` for frame `idx` once its image is decoded (the old frame stays until then). */
  private async decoded(idx: number, url: string): Promise<void> {
    const im = new Image();
    im.src = url;
    await im.decode?.().catch(() => this.bad.add(idx));
    this.ready.set(idx, url);
    // Keep the frames around the playhead; free the rest.
    for (const [i, u] of this.ready) {
      if (Math.abs(i - this.want) > AHEAD + 1 && i !== this.shown) {
        this.ready.delete(i);
        this.asked.delete(i);
        // Tile images are this track's; `can` images are the recording's assets.
        if (this.frames[i].tile) URL.revokeObjectURL(u);
      }
    }
    if (idx === this.want && this.el) {
      paint(this.el, url);
      this.shown = idx;
    }
    const w = this.waiters;
    this.waiters = [];
    for (const f of w) f();
  }

  private async placeholder(text: string, idx: number): Promise<void> {
    const f = this.frames[idx];
    const c = new OffscreenCanvas(Math.max(2, f.w), Math.max(2, f.h));
    const x = c.getContext("2d")!;
    const { width: w, height: h } = c;
    x.fillStyle = "#1b1b1f";
    x.fillRect(0, 0, w, h);
    x.fillStyle = "#e6e6e6";
    x.font = `${Math.max(10, Math.round(h / 14))}px system-ui, sans-serif`;
    x.textAlign = "center";
    x.textBaseline = "middle";
    x.fillText(text, w / 2, h / 2, w * 0.9);
    await this.decoded(idx, URL.createObjectURL(await c.convertToBlob()));
  }

  /** Resolves once the wanted frame is shown: true, or false if it could not be. */
  settled(): Promise<boolean> {
    return new Promise((res) => {
      const c = (): unknown => (this.want < 0 || !this.el || this.shown === this.want ? res(!this.bad.has(this.want)) : this.waiters.push(c));
      c();
    });
  }

  destroy(): void {
    for (const [i, u] of this.ready) if (this.frames[i].tile) URL.revokeObjectURL(u);
    this.ready.clear();
  }
}

/** `left`: `el` is no longer the video's (its document was rebuilt): ends the wait for its picture. */
type Host = { v: HTMLVideoElement; el: HTMLElement; at: number; busy: boolean; url?: string; bad?: boolean; wake?: () => void; left?: () => void };

export function create(host: MediaHost): MediaExt {
  const tiles = new Map<string, PixelTrack>();
  const byId = new Map<number, PixelTrack>();
  let port: ((m: CodecIn) => void) | null = null;
  const codec = () => (port ??= codecPort((m) => byId.get(m.id)?.result(m)));
  const media = new Map<string, State[]>();
  const kfs: Array<{ t: number; epoch: number }> = [];
  /** Recorded CSS animation timing by "element name": [time recorded, epoch, start, rate]. An animation
   *  the engine stopped stands at its start, paused, as the new, unstarted one the page made of it
   *  would (rate 0, time 0). */
  const anims = new Map<string, number[][]>();
  const addAnim = (t: number, epoch: number, id: number, n: string, v: number[] | null): void => {
    const k = id + " " + n;
    (anims.get(k) || anims.set(k, []).get(k)!).push([t, epoch, ...(v || [0, 0])]);
  };
  /** Recorded transitions by epoch, and the Web Animations running them (by element/property/start). */
  const trans = new Map<number, Map<string, Transition>>();
  /** Each video's recorded box styles over time, by epoch:id. */
  const vstyles = new Map<string, Array<{ t: number; css: string }>>();
  /** The box style each video has now: what was set (as it reads back), and what it replaced. */
  const styled = new WeakMap<Element, { css: string; set: string[][] }>();
  const applyVstyle = (el: HTMLElement, css: string): void => {
    const st = el.style, was = styled.get(el);
    if (was?.css === css && was.set.every(([p, v]) => st.getPropertyValue(p) === v)) return;
    // The whole state at t, never on top of an earlier one: a property the video no longer has
    // goes back to what the page's own style says.
    for (const [p, v, old, prio] of was?.set || []) if (st.getPropertyValue(p) === v) st.setProperty(p, old, prio);
    const set = css.split(";").filter(Boolean).map((d) => {
      const i = d.indexOf(":"), p = d.slice(0, i), old = [st.getPropertyValue(p), st.getPropertyPriority(p)];
      st.setProperty(p, d.slice(i + 1), "important");
      return [p, st.getPropertyValue(p), ...old];
    });
    styled.set(el, { css, set });
  };
  const addVstyle = (epoch: number, t: number, list: [number, string][] | undefined): void => {
    for (const [id, css] of list || []) {
      const k = `${epoch}:${id}`;
      let l = vstyles.get(k);
      if (!l) vstyles.set(k, (l = []));
      l.push({ t, css });
    }
  };
  /** Host-side players of replayed videos, their image, and the frame it shows. */
  const hosts = new Map<string, Host>();
  /** What the last sync showed: pixel tracks and host videos (by node id). */
  const touched = new Map<PixelTrack | Host, number>();
  const running = new Map<string, Animation>();
  // A live replica runs its transitions natively, as the page does (live.ts): the page's recorded
  // ones are the same transitions (or mirror the viewer's own pointer state, one RTT late), so
  // they are not run on top. (Files run no CSS transitions: theirs are the recorded ones.)
  const addTrans = (epoch: number, list: Transition[] | undefined): void => {
    if (host.live) return;
    let m = trans.get(epoch);
    if (!m) trans.set(epoch, (m = new Map()));
    for (const tr of list || []) m.set(`${tr.id} ${tr.p} ${tr.t} ${tr.span}`, tr);
  };
  let indexed = 0;
  let muted = false;
  /** The recording's audio tracks (`doc.audio`), made at the first sync. */
  let tracks: Array<{ el: HTMLAudioElement; track: AudioTrack }> | undefined;
  const live = host.live ? createLiveMedia({ ...host, track: host.live, paint }) : null;

  const index = (): void => {
    const events = host.doc.events;
    for (; indexed < events.length; indexed++) {
      const [t, code, p] = events[indexed];
      if (code === "kf") {
        kfs.push({ t, epoch: p.epoch });
        addTrans(p.epoch, p.frame.trans);
        addVstyle(p.epoch, t, p.frame.vstyle);
        for (const [id, n, s, r] of p.frame.anims || []) addAnim(t, p.epoch, id, n, [s, r]);
      } else if (code === "mut") {
        addTrans(p.epoch, p.tr);
        addVstyle(p.epoch, t, p.vstyle);
        for (const [id, n, v] of p.anim || []) addAnim(t, p.epoch, id, n, v);
      }
      else if ((code === "tile" && !live) || code === "can") {
        const key = `${p.epoch}:${p.id}`;
        let tr = tiles.get(key);
        if (!tr) {
          // Tracks are numbered for the codec (an element id repeats across epochs).
          tiles.set(key, (tr = new PixelTrack(host, tiles.size, codec)));
          byId.set(tr.id, tr);
        }
        tr.frames.push(code === "can" ? { t, a: p.asset, w: p.w, h: p.h } : { ...p, t, tile: true });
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
    if (r > 0) setRate(el, r * rate);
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

  /** Shows the host video's current frame on its image, once decoded (the old one stays until then).
   *  Colour-managed as the engine shows a video: from the frame's primaries to sRGB (a canvas
   *  draws a frame's values as sRGB, so e.g. a BT.601/SMPTE-C video would look too saturated). */
  const frame = async (h: Host): Promise<void> => {
    const { v, el } = h;
    if (h.busy || v.seeking || v.readyState < 2 || (v.currentTime === h.at && el.getAttribute("src") === h.url)) return;
    h.busy = true;
    try {
      const at = v.currentTime;
      const c = new OffscreenCanvas(v.videoWidth, v.videoHeight);
      const x = c.getContext("2d", { willReadFrequently: true })!;
      x.drawImage(v, 0, 0);
      let prim = "bt709";
      try {
        const f = new VideoFrame(v);
        prim = f.colorSpace.primaries || prim;
        f.close();
      } catch {
        // no WebCodecs: drawn as is
      }
      const m = gamut(prim);
      if (m) {
        const img = x.getImageData(0, 0, c.width, c.height), d = img.data;
        for (let i = 0; i < d.length; i += 4) {
          const r = LIN[d[i]], g = LIN[d[i + 1]], b = LIN[d[i + 2]];
          d[i] = enc(m[0] * r + m[1] * g + m[2] * b);
          d[i + 1] = enc(m[3] * r + m[4] * g + m[5] * b);
          d[i + 2] = enc(m[6] * r + m[7] * g + m[8] * b);
        }
        x.putImageData(img, 0, 0);
      }
      // Lossless: the frame exactly as the browser decoded it (a lossy encoding shifts colours).
      const url = URL.createObjectURL(await c.convertToBlob({ type: "image/png" }));
      const im = new Image();
      im.src = url;
      await im.decode?.().catch(() => {});
      // Shown once the element itself has loaded it. (Firefox's decode() right after a new src
      // resolves for the picture before it, still up: a seek ended with the old frame.)
      // An element whose document went away never loads it, before this or during: the frame goes to
      // the video's new one instead (`wake`).
      if (h.el !== el) return URL.revokeObjectURL(url);
      const left = new Promise<void>((r) => (h.left = r));
      const loaded = new Promise((r) => (el.onload = el.onerror = r));
      el.setAttribute("src", url);
      await Promise.race([left, loaded.then(() => (el as HTMLImageElement).decode?.()).catch(() => {})]);
      if (h.url) URL.revokeObjectURL(h.url);
      h.url = url;
      h.at = at;
    } catch {
      h.bad = true;
    } finally {
      h.busy = false;
      h.wake?.();
    }
  };

  const syncTracks = (ms: number, playing: boolean, rate: number): void => {
    if (!tracks) {
      tracks = [];
      if (typeof Audio === "undefined") return;
      for (const track of host.doc.audio || []) {
        const url = host.assetUrls.get(track.asset);
        if (!url) continue;
        try {
          const el = new Audio(url);
          el.preload = "auto";
          el.volume = Math.max(0, Math.min(1, track.gain ?? 1));
          el.muted = muted;
          tracks.push({ el, track });
        } catch {
          // Ignore unsupported audio environment
        }
      }
    }
    for (const { el, track } of tracks) {
      const r = track.rate ?? 1, trackLocalSec = ((ms - track.startMs) * r + (track.offsetMs ?? 0)) / 1000;
      try {
        setRate(el, r * rate);
        // Before it starts, and after its stretch or its sound ends (play() would start it over).
        if (ms < track.startMs || ms >= track.startMs + (track.durMs ?? Infinity) || trackLocalSec >= el.duration) {
          if (!el.paused) el.pause();
          el.currentTime = Math.max(0, (track.offsetMs ?? 0) / 1000);
          continue;
        }
        if (Math.abs(el.currentTime - trackLocalSec) > 0.15) {
          el.currentTime = Math.max(0, trackLocalSec);
        }
        if (playing && !muted) {
          if (el.paused) {
            el.play()?.catch(() => {
              // Ignore autoplay restriction rejections
            });
          }
        } else if (!el.paused) {
          el.pause();
        }
      } catch {
        // Ignore audio seek errors before metadata loads
      }
    }
  };

  /** A host video's frame for the synced time is on its image: true, or false if it can't be.
   *  Woken by the video's own events and by each frame shown. */
  const hostSettled = (h: Host): Promise<boolean> =>
    new Promise((res) => {
      const v = h.v;
      const evs = ["seeked", "loadeddata", "error"];
      const end = (ok: boolean): void => {
        for (const e of evs) v.removeEventListener(e, check);
        h.wake = undefined;
        res(ok);
      };
      const check = (): void => {
        if (h.bad || v.error) return end(false);
        if (!v.seeking && v.readyState >= 2 && v.currentTime === h.at && h.el.getAttribute("src") === h.url) return end(true);
        void frame(h);
      };
      for (const e of evs) v.addEventListener(e, check);
      h.wake = check;
      check();
    });

  return {
    top: applyTopLayer,
    boxes: applySizes,
    pump: live ? () => live.pump(muted) : undefined,
    stats: live ? () => live.stats() : undefined,
    sync(ms, playing, rate, m) {
      muted = m;
      if (host.doc.audio?.length) syncTracks(ms, playing, rate);
      index();
      touched.clear();
      live?.pump(muted);
      const k = lastAt(kfs, ms);
      if (k < 0) return;
      const epoch = kfs[k].epoch;
      for (const [key, tr] of tiles) {
        const [e, id] = key.split(":").map(Number);
        if (e !== epoch) continue;
        const el = host.byId(id);
        // An element whose media bytes are packed shows them: the file is truer than pixels.
        if (media.has(key)) continue;
        // The first capture lands a few frames after the keyframe that made the element a
        // target; until then it is the best (and only) knowledge of its pixels.
        const idx = lastAt(tr.frames, ms);
        if (el && el.nodeType === 1 && (idx >= 0 || tr.frames[0].tile)) {
          tr.show(el as Element, Math.max(0, idx), playing);
          touched.set(tr, id);
        }
      }
      // CSS animations: timed from their record at t (the player timed every animation from the
      // timeline before this; a recorded one runs from its engine start and rate). Only one on
      // the document timeline has a time: a scroll- or view-driven one follows the scroll state.
      const of = new Map<Element | null, Animation[]>();
      if (anims.size) for (const a of host.anims()) {
        const t = (a.effect as KeyframeEffect).target;
        (of.get(t) || of.set(t, []).get(t)!).push(a);
      }
      for (const [key, list] of anims) {
        let rec: number[] | undefined;
        for (const x of list) if (x[0] <= ms && x[1] === epoch) rec = x;
        const i = key.indexOf(" ");
        const el = rec && (host.byId(+key.slice(0, i)) as Element | null);
        if (!rec || !el) continue;
        for (const a of of.get(el) || []) {
          if ((a as CSSAnimation).animationName !== key.slice(i + 1) || a.timeline !== el.ownerDocument.timeline) continue;
          try {
            if (playing && rec[3]) {
              a.playbackRate = rate * rec[3];
              if (a.playState === "paused") a.play();
            } else a.pause();
            a.currentTime = rec[3] ? Math.max(0, (ms - rec[2]) * rec[3]) : rec[2];
          } catch (e) {
            console.debug("domcast: animation not timed", key, e);
          }
        }
      }
      // In the order they started (the recorder may learn of one late): of two on one property the
      // later one applies, and a Web Animation made later wins.
      for (const [key, tr] of [...(trans.get(epoch) || [])].sort((a, b) => a[1].t - b[1].t)) {
        const el = host.byId(tr.id) as Element | null;
        let a = running.get(key);
        if (!el || ms < tr.t || ms > tr.t + (tr.delay || 0) + tr.d || (tr.span && (ms < tr.span[0] || ms >= tr.span[1]))) {
          a?.cancel();
          running.delete(key);
          continue;
        }
        if (!a || (a.effect as KeyframeEffect).target !== el) {
          a?.cancel();
          a = el.animate([{ [tr.p]: tr.from, easing: tr.e || "linear" }, { [tr.p]: tr.to }], { duration: tr.d, delay: tr.delay, fill: "backwards" });
          running.set(key, a);
        }
        if (playing) {
          a.playbackRate = rate;
          if (a.playState !== "running") a.play();
        } else a.pause();
        a.currentTime = ms - tr.t;
      }
      for (const [key, list] of vstyles) {
        const [e, id] = key.split(":").map(Number);
        const el = e === epoch ? (host.byId(id) as HTMLElement | null) : null;
        const s = list[lastAt(list, ms)];
        if (el?.style && s) applyVstyle(el, s.css);
      }
      for (const [key, list] of media) {
        const [e, id] = key.split(":").map(Number);
        const el = e === epoch ? (host.byId(id) as HTMLElement | null) : null;
        if (!el) continue;
        const s = list[lastAt(list, ms)];
        if (typeof (el as HTMLMediaElement).play === "function") {
          syncMedia(el as HTMLMediaElement, s, ms, playing, rate, muted);
          continue;
        }
        // A replayed <video> (an <img>): its file plays host-side; its current frame is the image.
        const src = el.getAttribute("data-dc-src") || el.querySelector("source[src]")?.getAttribute("src");
        // Only the recording's own bytes (an asset's blob: URL) play here: any other URL would be
        // fetched from this page's origin, which is not the recorded site.
        if (!src || !/^(blob|data):/.test(src)) continue;
        let h = hosts.get(key);
        if (!h) {
          const v = document.createElement("video");
          v.preload = "auto";
          v.playsInline = true;
          v.src = src;
          hosts.set(key, (h = { v, el, at: -1, busy: false }));
        }
        if (h.el !== el) {
          h.el = el;
          h.left?.();
        }
        syncMedia(h.v, s, ms, playing, rate, muted);
        touched.set(h, id);
        void frame(h);
      }
    },
    async settled() {
      const failed: number[] = [];
      await Promise.all(
        [...touched].map(async ([x, id]) => {
          if (!(await (x instanceof PixelTrack ? x.settled() : hostSettled(x)))) failed.push(id);
        }),
      );
      if (failed.length) throw Object.assign(new Error(`domcast: nodes ${failed.join(", ")} could not be painted`), { nodes: failed });
    },
    destroy() {
      for (const { el } of tracks || []) {
        try {
          el.pause();
          el.removeAttribute("src");
          el.load?.();
        } catch {
          // Ignore teardown errors
        }
      }
      live?.destroy();
      for (const h of hosts.values()) {
        h.v.pause();
        h.v.removeAttribute("src");
        if (h.url) URL.revokeObjectURL(h.url);
      }
      for (const a of running.values()) a.cancel();
      for (const tr of tiles.values()) tr.destroy();
      tiles.clear();
    },
  };
}

(globalThis as unknown as { domcastMedia?: { create: typeof create } }).domcastMedia = { create };
