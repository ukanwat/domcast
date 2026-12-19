/**
 * Live media (part of `media.min.js`): pixel tiles and the page's sound as real-time tracks.
 *
 * A file's tiles are decoded on demand around the playhead (`media.ts`). A live stream is a
 * continuous track instead: every `tile` frame is decoded once, in order, as its bytes land,
 * and shown in its element's box as an image (no `<video>`: the same image path as files).
 * `aud` runs are decoded (WebCodecs `AudioDecoder`) and played back to back through Web Audio.
 *
 * A picture shares the sound's clock only if it has sound: a video playing its own sound (`snd`
 * on its frames). A run of engine time `t` plays at `anchor + t`; such a video's frame of time
 * `t` shows when its sound is heard, so picture and sound stay together however each was
 * delayed on the way (a frame that lands after its time shows at once: late, never reordered,
 * and the sound never waits for pictures). Every other picture (canvas, WebGL, a muted video)
 * shows as soon as it is decoded, in capture order. A run that lands after its time moves the anchor later by
 * that much: the playout delay is the largest lateness seen, and it shrinks again when every
 * run of a while arrived with room to spare (the sound skips ahead by that much, crossfaded). A late run of silence is skipped instead: it has
 * nothing to hear, so it never adds delay (a page without sound keeps the least delay). Without
 * any sound (none captured, or the audio clock not started), frames show as soon as decoded.
 *
 * The media lane drops frames a newer key frame supersedes, and late media whole (see the
 * stream's `Lanes::queue_media`); bytes arrive in order, so a missing asset with a later one
 * present was dropped: a track skips to its next key frame.
 */
import type { AudPayload, DcastDocument, DcastEvent, TilePayload } from "./types";

export interface LiveMediaHost {
  doc: DcastDocument;
  /** The media track: tile frames and sound, in capture order (appended as they arrive). */
  track: DcastEvent[];
  assetUrls: Map<string, string>;
  byId(id: number): Node | null;
  /** The nodes of the document still on screen while the next one is built out of sight. */
  leaving?(): Map<number, Node> | undefined;
  /** Shows `url` as `el`'s pixels (media.ts `paint`). */
  paint(el: Element, url: string): void;
}

export interface LiveMediaStats {
  /** Tile frames decoded, shown, and skipped (superseded or dropped on the way). */
  decoded: number;
  shown: number;
  skipped: number;
  /** Audio runs played, and how often playback restarted after running dry. */
  runs: number;
  underruns: number;
  /** Sound that landed later than the largest playout delay (1 s) allows: skipped, never played
   *  out of time (a run played late lands on top of the next ones). */
  late: number;
  /** Current playout delay (ms) from the audio anchor's cushion. */
  delayMs: number;
  /** The audio output's own latency (ms): sound is heard this long after it is played. */
  outputMs: number;
}

/** Diagnostics: called for each frame shown (`v`, engine t, wall ms) and each run scheduled
 *  (`a`, engine t, wall ms it is heard, its PCM). */
type Tap = (kind: "v" | "a" | "d" | "r", t: number, wall: number, pcm?: Float32Array) => void;
const tap = (): Tap | undefined => (globalThis as { __dcMediaTap?: Tap }).__dcMediaTap;
const wallNow = (): number => performance.timeOrigin + performance.now();

/** BMP (32-bit, RGBA bit masks, top-down) of `w`x`h` RGBA pixels: an image the browser decodes
 *  with no compression step (a PNG would cost more than the frame interval). */
function bmp(w: number, h: number, rgba: Uint8ClampedArray): Blob {
  const head = new DataView(new ArrayBuffer(122));
  head.setUint16(0, 0x4d42, true);
  head.setUint32(2, 122 + rgba.length, true);
  head.setUint32(10, 122, true);
  head.setUint32(14, 108, true); // BITMAPV4HEADER
  head.setInt32(18, w, true);
  head.setInt32(22, -h, true);
  head.setUint16(26, 1, true);
  head.setUint16(28, 32, true);
  head.setUint32(30, 3, true); // BI_BITFIELDS
  head.setUint32(34, rgba.length, true);
  head.setUint32(54, 0x000000ff, true);
  head.setUint32(58, 0x0000ff00, true);
  head.setUint32(62, 0x00ff0000, true);
  head.setUint32(66, 0xff000000, true);
  head.setUint32(70, 0x73524742, true); // 'sRGB'
  return new Blob([head.buffer, rgba as unknown as BlobPart], { type: "image/bmp" });
}

/** The asset of `items[0]`: its bytes, `null` when it was dropped (a later one is here), or
 *  `undefined` while it is still on the way. Assets are by content, so one can serve several
 *  items (silence, a still picture): `drop` says this one is done with it. */
async function take(host: LiveMediaHost, drop: (a?: string) => void, items: Array<{ a?: string }>): Promise<ArrayBuffer | null | undefined> {
  const a = items[0].a;
  const url = a && host.assetUrls.get(a);
  if (!url) {
    if (a && !items.some((x) => x.a && x.a !== a && host.assetUrls.has(x.a))) return undefined;
    drop(a);
    return null;
  }
  try {
    return await (await fetch(url)).arrayBuffer();
  } catch {
    return null; // revoked under us: as if dropped
  } finally {
    drop(a);
  }
}

/** Closes a decoder (one that failed is closed already, and closing it again throws). */
const shut = (dec: VideoDecoder | AudioDecoder | null): void => void (dec && dec.state !== "closed" && dec.close());

type TileItem = TilePayload & { t: number };

class Track {
  q: TileItem[] = [];
  dec: VideoDecoder | null = null;
  codec = "";
  needKey = true;
  feeding = false;
  /** Decoded frames waiting for their time, oldest first. */
  ready: Array<{ t: number; vf: VideoFrame }> = [];
  /** The element plays its own sound (`snd`): its frames wait for the sound's clock. */
  snd = false;
  painting = false;
  url = "";
  closed = false;
  constructor(readonly epoch: number, readonly id: number) {}
  /** (Whatever awaited a frame's bytes or image meanwhile finds it closed.) */
  close(): void {
    this.closed = true;
    shut(this.dec);
    for (const r of this.ready) r.vf.close();
    this.ready = [];
    if (this.url) URL.revokeObjectURL(this.url);
  }
}

export function createLiveMedia(host: LiveMediaHost) {
  const tracks = new Map<string, Track>();
  const runs: Array<AudPayload & { t: number }> = [];
  const refs = new Map<string, number>();
  const ref = (a?: string): void => void (a && refs.set(a, (refs.get(a) || 0) + 1));
  /** An item is done with asset `a`: its bytes leave the asset map with the last to use them. */
  const drop = (a?: string): void => {
    if (!a) return;
    const n = (refs.get(a) || 1) - 1;
    if (n > 0) return void refs.set(a, n);
    refs.delete(a);
    const url = host.assetUrls.get(a);
    if (url) host.assetUrls.delete(a), URL.revokeObjectURL(url);
  };
  const stats: LiveMediaStats = { decoded: 0, shown: 0, skipped: 0, runs: 0, underruns: 0, late: 0, delayMs: 0, outputMs: 0 };
  let epoch = -1;
  /** The epoch of the document on screen (before `epoch` while that one is built). */
  let shownEpoch = -1;
  let destroyed = false;
  let indexed = 0;
  let indexedMedia = 0;
  let ctx: AudioContext | null = null;
  let gain: GainNode | null = null;
  /** What runs play into, on its way to `gain`: a new one from each time the sound skips ahead. */
  let bus: GainNode | null = null;
  /** From `at` on, only runs scheduled from now on are heard: those before, some of which play
   *  past it, fade out as the new ones fade in (5 ms: no click, and never one over the other). */
  const skipTo = (at: number): void => {
    const c = ctx!;
    const old = bus;
    bus = c.createGain();
    bus.connect(gain!);
    if (!old) return;
    for (const [b, from] of [[old, 1], [bus, 0]] as const) {
      b.gain.setValueAtTime(from, at);
      b.gain.linearRampToValueAtTime(1 - from, at + 0.005);
    }
    setTimeout(() => old.disconnect(), (at - c.currentTime) * 1000 + 100); // silent by then
  };
  let adec: AudioDecoder | null = null;
  let aconf = "";
  /** Times (ms) of the packets given to the audio decoder whose output has not come yet. */
  const sent: number[] = [];
  let feedingAudio = false;
  /** Audio time (s) at which engine time 0 plays; the cushion it was set with (s). */
  let anchor: number | null = null;
  let cushion = 0.12;
  /** Least room a run had in the current window. */
  let room = Infinity;
  let roomSince = 0;
  let timer = 0;
  /** When a frame of time `t` of track `tr` shows (wall ms): a video playing its own sound
   *  when that time is heard; every other picture (canvas, WebGL, a silent video) at once. */
  const dueAt = (tr: Track, t: number, now: number): number => (tr.snd && ctx && anchor !== null && ctx.state === "running" ? heardAt(t) : now);

  // Autoplay: an AudioContext starts suspended until the page gets a user gesture.
  const resume = (): void => void ctx?.resume().catch(() => {});
  for (const ev of ["pointerdown", "keydown"]) addEventListener(ev, resume, true);

  /** Wall-clock ms at which engine time `t` is heard. */
  const heardAt = (t: number): number => {
    const c = ctx!;
    const lat = (c.outputLatency || 0) + (c.baseLatency || 0);
    return wallNow() + (anchor! + t / 1000 + lat - c.currentTime) * 1000;
  };
  /** Something of time `t` landed `late` s after its time: play everything that much later. */
  const later = (late: number): void => {
    if (anchor === null || late <= 0) return;
    const add = Math.min(late, 1 - cushion);
    if (add <= 0) return;
    cushion += add;
    anchor += add;
    stats.delayMs = cushion * 1000;
  };

  const index = (): void => {
    const evs = host.doc.events;
    for (; indexed < evs.length; indexed++) {
      const [, code, p] = evs[indexed];
      if (code === "kf") epoch = p.epoch;
    }
    const media = host.track;
    for (; indexedMedia < media.length; indexedMedia++) {
      const [t, code, p] = media[indexedMedia];
      if (code === "tile" && !p.drm) {
        const key = `${p.epoch}:${p.id}`;
        let tr = tracks.get(key);
        if (!tr) tracks.set(key, (tr = new Track(p.epoch, p.id)));
        tr.q.push({ ...p, t });
        ref(p.a);
      } else if (code === "aud") runs.push({ ...p, t }), ref(p.a);
    }
    if (!host.leaving?.()) shownEpoch = epoch;
    // Tracks of documents no longer shown (with the frames they had still to decode).
    for (const [k, tr] of tracks) if (tr.epoch < shownEpoch) {
      tr.close();
      tracks.delete(k);
      // (One being read drops its own.)
      for (const f of tr.q.slice(tr.feeding ? 1 : 0)) drop(f.a);
    }
  };

  /** The elements a track's pictures show in: its document's, on screen or being built. */
  const paint = (tr: Track, url: string): void => {
    const old = host.leaving?.();
    for (const n of [tr.epoch === epoch && host.byId(tr.id), tr.epoch === shownEpoch && old?.get(tr.id)]) if (n && n.nodeType === 1) host.paint(n as Element, url);
  };

  const feed = async (tr: Track): Promise<void> => {
    if (tr.feeding) return;
    tr.feeding = true;
    try {
      while (tr.q.length) {
        const b = await take(host, drop, tr.q);
        // (Closed meanwhile: its page was left.)
        if (b === undefined || tr.closed) break;
        const f = tr.q.shift()!;
        if (b === null || (tr.needKey && !f.key)) {
          if (b === null) tr.needKey = true;
          stats.skipped++;
          continue;
        }
        if (f.key && (f.codec !== tr.codec || !tr.dec || tr.dec.state === "closed")) {
          shut(tr.dec);
          tr.dec = new VideoDecoder({
            output: (vf) => {
              stats.decoded++;
              tap()?.("d", vf.timestamp / 1000, wallNow());
              tr.ready.push({ t: vf.timestamp / 1000, vf });
              schedule();
            },
            error: (e) => {
              console.error(`domcast: live tile of node ${tr.id} failed to decode: ${e.message}`);
              tr.needKey = true;
              tr.dec = null;
            },
          });
          tr.codec = f.codec || "";
          tr.dec.configure({ codec: tr.codec, optimizeForLatency: true });
        }
        if (!tr.dec) continue;
        tr.needKey = false;
        tr.snd = !!f.snd;
        try {
          tr.dec.decode(new EncodedVideoChunk({ type: f.key ? "key" : "delta", timestamp: f.t * 1000, data: b }));
        } catch (e) {
          // One frame failed: the track resumes at its next key frame.
          console.error(`domcast: live tile of node ${tr.id}: ${(e as Error).message}`);
          tr.needKey = true;
        }
      }
    } finally {
      tr.feeding = false;
    }
  };

  const feedAudio = async (): Promise<void> => {
    if (feedingAudio) return;
    feedingAudio = true;
    try {
      while (runs.length) {
        const b = await take(host, drop, runs);
        if (b === undefined || destroyed) break;
        const r = runs.shift()!;
        if (!b) continue;
        tap()?.("r", r.t, wallNow());
        if (!ctx) {
          ctx = new AudioContext({ latencyHint: "interactive", sampleRate: r.sr });
          gain = ctx.createGain();
          gain.connect(ctx.destination);
          skipTo(0);
          resume();
        }
        const conf = `${r.codec}/${r.sr}/${r.ch}`;
        if (!adec || adec.state === "closed" || conf !== aconf) {
          shut(adec);
          aconf = conf;
          sent.length = 0;
          adec = new AudioDecoder({ output: play, error: (e) => console.error(`domcast: live audio failed to decode: ${e.message}`) });
          adec.configure({ codec: r.codec, sampleRate: r.sr, numberOfChannels: r.ch });
        }
        const v = new Uint8Array(b);
        try {
          for (let o = 0, i = 0; o + 2 <= v.length; i++) {
            const n = v[o] | (v[o + 1] << 8);
            sent.push(r.t + i * r.f);
            adec.decode(new EncodedAudioChunk({ type: "key", timestamp: (r.t + i * r.f) * 1000, duration: r.f * 1000, data: v.subarray(o + 2, o + 2 + n) }));
            o += 2 + n;
          }
        } catch (e) {
          console.error(`domcast: live audio: ${(e as Error).message}`);
          adec = null;
        }
      }
    } finally {
      feedingAudio = false;
    }
  };

  const play = (ad: AudioData): void => {
    const c = ctx!;
    // Each packet decodes to one output, in order: its time is the packet's. (The decoder's own
    // output timestamps run on from the first one by decoded duration, ignoring the inputs':
    // after one dropped or skipped run every later run would play behind its time.)
    const t = sent.shift() ?? ad.timestamp / 1000;
    const buf = c.createBuffer(ad.numberOfChannels, ad.numberOfFrames, ad.sampleRate);
    let sound = false;
    for (let ch = 0; ch < ad.numberOfChannels; ch++) {
      const plane = new Float32Array(ad.numberOfFrames);
      ad.copyTo(plane, { planeIndex: ch, format: "f32-planar" });
      if (!sound) for (const v of plane) if (v > 1e-4 || v < -1e-4) (sound = true);
      buf.copyToChannel(plane, ch);
    }
    ad.close();
    if (c.state !== "running") return;
    if (anchor === null) {
      anchor = c.currentTime + cushion - t / 1000;
      stats.delayMs = cushion * 1000;
    }
    let at = anchor + t / 1000;
    const spare = at - c.currentTime;
    if (!sound && spare < 0.005) {
      // Late silence: nothing to hear, so nothing to wait for.
      schedule();
      return;
    }
    if (spare < 0.005) {
      // Ran dry: this run is late by `-spare`. Everything plays that much later from now on.
      stats.underruns++;
      later(0.005 - spare + 0.02);
      at = anchor + t / 1000;
      if (at - c.currentTime < 0.005) {
        stats.late++;
        schedule();
        return;
      }
    } else {
      // A while with room to spare in every run: give back the spare (lower delay).
      room = Math.min(room, spare);
      if (c.currentTime - roomSince > 2.5) {
        if (room > 0.06 && room !== Infinity) {
          const back = room - 0.04;
          anchor -= back;
          cushion = Math.max(0.04, cushion - back);
          stats.delayMs = cushion * 1000;
          at = anchor + t / 1000;
          // The last `back` of the runs before this one would play over it: skipped.
          skipTo(at);
        }
        room = Infinity;
        roomSince = c.currentTime;
      }
    }
    const src = c.createBufferSource();
    src.buffer = buf;
    src.connect(bus!);
    src.start(at);
    stats.runs++;
    tap()?.("a", t, heardAt(t), buf.getChannelData(0));
    schedule();
  };

  /** Shows each track's newest frame that is due; sets a timer for the next. */
  const schedule = (): void => {
    clearTimeout(timer);
    let next = Infinity;
    const now = wallNow();
    for (const tr of tracks.values()) {
      let due = -1;
      for (let i = 0; i < tr.ready.length; i++) {
        const at = dueAt(tr, tr.ready[i].t, now);
        if (at <= now + 2) due = i;
        else {
          next = Math.min(next, at);
          break;
        }
      }
      if (due < 0 || tr.painting) continue;
      // Older due frames are superseded by the newest due one.
      for (const r of tr.ready.splice(0, due)) r.vf.close(), stats.skipped++;
      const { t, vf } = tr.ready.shift()!;
      void show(tr, t, vf);
    }
    if (next < Infinity) timer = setTimeout(schedule, Math.max(1, next - now)) as unknown as number;
  };

  const show = async (tr: Track, t: number, vf: VideoFrame): Promise<void> => {
    tr.painting = true;
    try {
      const w = vf.displayWidth, h = vf.displayHeight;
      const c = new OffscreenCanvas(w, h);
      const x = c.getContext("2d", { willReadFrequently: true })!;
      x.drawImage(vf, 0, 0);
      vf.close();
      const url = URL.createObjectURL(bmp(w, h, x.getImageData(0, 0, w, h).data));
      const im = new Image();
      im.src = url;
      await im.decode().catch(() => {});
      if (tr.closed) return URL.revokeObjectURL(url);
      paint(tr, url);
      if (tr.url) URL.revokeObjectURL(tr.url);
      tr.url = url;
      stats.shown++;
      tap()?.("v", t, wallNow());
    } finally {
      tr.painting = false;
      if (tr.ready.length) schedule();
    }
  };

  return {
    /** New events or assets: decode what has landed. */
    pump(muted: boolean): void {
      index();
      for (const tr of tracks.values()) void feed(tr);
      void feedAudio();
      if (gain) gain.gain.value = muted ? 0 : 1;
      // Re-apply a shown frame (a state change may have rebuilt the element).
      for (const tr of tracks.values()) if (tr.url) paint(tr, tr.url);
    },
    stats: (): LiveMediaStats => ({ ...stats, outputMs: ctx ? ((ctx.outputLatency || 0) + (ctx.baseLatency || 0)) * 1000 : 0 }),
    destroy(): void {
      destroyed = true;
      clearTimeout(timer);
      for (const ev of ["pointerdown", "keydown"]) removeEventListener(ev, resume, true);
      for (const tr of tracks.values()) tr.close();
      tracks.clear();
      shut(adec);
      void ctx?.close();
    },
  };
}
