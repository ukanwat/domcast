import { decodeAssetBytes } from "./decode";
import { LateAssets, unquote } from "./live-assets";
import { LiveState } from "./live-state";
import { loadMedia, needsMedia } from "./load-media";
import { type LiveHooks, createPlayer, mountPlayer } from "./player";
import type { DcastDocument, DcastEvent, DecodedDcast, DomcastPlayer, PlayerOptions } from "./types";
import type { LiveMediaStats } from "./live-media";

// Frame types (crates/domcast-stream/src/frame.rs).
const HELLO = 0x01;
const KF = 0x02;
const EVENTS = 0x03;
const ASSET = 0x04;
/** What the subset of a font here lacks for the frames after this (`{hash, sub, lacks}`). */
const FONT = 0x0a;
const PING = 0x05;
const PONG = 0x06;
const END = 0x07;
const RESUME = 0x10;
const INPUT = 0x20;
const CONTROL_REQUEST = 0x21;
const CONTROL_GRANT = 0x22;
const CONTROL_RELEASE = 0x23;
const NAV = 0x24;
const VIEWPORT = 0x25;
const INPUT_TIMING = 0x26;
const ACK = 0x27;
const NAV_RESULT = 0x28;
const DIALOG = 0x29;
/** One real-time media event (`tile`, `aud`), outside the state's sequence. */
const MEDIA = 0x0b;
const WANT = 0x12;
const GOT = 0x13;
const MISSING = 0x14;
const FRAME_PART = 0x09;
/** The same page address (a trailing slash on an empty path, a fragment aside). */
const sameUrl = (a: string, b: string): boolean => {
  const norm = (u: string): string => u.replace(/#.*$/, "").replace(/^([a-z]+:\/\/[^/?]+)\/?(?=$|\?)/i, "$1/");
  return norm(a) === norm(b);
};

/** One input for the recorded page, in its CSS pixels (see `domcast_stream::Input`). */
export type LiveInput =
  | { k: "mouse"; t: "mousePressed" | "mouseReleased" | "mouseMoved"; x: number; y: number; button?: string; buttons?: number; clicks?: number; mods?: number; id?: number; fx?: number; fy?: number }
  | { k: "wheel"; x: number; y: number; dx: number; dy: number; mods?: number }
  | { k: "key"; t: "keyDown" | "keyUp" | "rawKeyDown" | "char"; key?: string; code?: string; text?: string; vk?: number; mods?: number; location?: number; commands?: string[] }
  /** Text no key typed. `id`, `sel`: the field it goes to and what it replaces there (else: at the
   *  page's own selection); empty: what it replaces is deleted. */
  | { k: "text"; text: string; id?: number; sel?: [number, number] }
  | { k: "choice"; id: number; i: number; v: string; label: string }
  /** Scroller `id` (0: the document) moved natively without a wheel (a scrollbar drag). */
  | { k: "scroll"; id: number; x: number; y: number }
  | { k: "value"; id: number; v: string }
  | { k: "dialog"; accept: boolean; text?: string };

export interface LiveOptions extends Omit<PlayerOptions, "src"> {
  /** `ws://host:port/?t=TOKEN` */
  src: string;
  /** Token sent as a WebSocket subprotocol instead of in the URL. */
  token?: string;
  /** Keep assets by hash in IndexedDB and announce them on join (default true). */
  cache?: boolean;
  /** Forward pointer/keyboard input to the page while this viewer holds control (default true). */
  captureInput?: boolean;
}

export interface LiveStats {
  /** Capture (engine timestamp) to applied in this viewer, corrected by the PING clock offset. */
  latencyMs: { p50: number; p95: number; n: number };
  bytesPerSec: number;
  eventsPerSec: number;
  /** Timeline range held in memory (scrubbable). */
  buffered: { fromMs: number; toMs: number; events: number };
  rttMs: number;
  clockOffsetMs: number;
  /** Server wall clock (ms) of timeline time 0: engine time `t` happened at `t0Ms + t`. */
  t0Ms: number | null;
  /** Live video tiles and sound (once the page has any). */
  media: LiveMediaStats | null;
  lastSeq: number;
  live: boolean;
  connected: boolean;
  ended: boolean;
}

/** Per-stage timing, all in this viewer's wall clock (server times corrected by the offset). */
export interface LiveTrace {
  /** Inputs: sent here, received and dispatched (CDP acked) by the server. */
  inputs: Array<{ s: number; sent: number; recv: number; disp: number }>;
  /** State frames: engine emit (read done), arrived here, applied to the replica, painted. */
  frames: Array<{ seq: number; emit: number; arrived: number; applied: number; painted: number; bytes: number }>;
  /** Assets: first and last chunk arrival; `bytes` as sent (`enc`), and its type. */
  assets: Array<{ hash: string; bytes: number; first: number; done: number; mime: string; enc?: string }>;
}

export interface PredictionStats {
  edits: { made: number; checked: number; corrected: number };
  /** The latest corrections: what this viewer showed, and the page's acked value. */
  recent: Array<{ shown: string; page: string | undefined }>;
  scrolls: { made: number; checked: number; corrected: number };
  pending: number;
}

export interface LivePlayer extends DomcastPlayer {
  /** Recent per-stage timings (measurement). */
  trace(): LiveTrace;
  /** Local predictions made and how many the page's acked state corrected. */
  predictionStats(): PredictionStats;
  liveStats(): LiveStats;
  isLive(): boolean;
  /** Jump to the newest state and follow it. */
  goLive(): void;
  /** The "Live" button `<domcast-player>` shows in its bar. */
  control(): Element;
  lastSeq(): number;
  ended(): boolean;
  canControl(): boolean;
  hasControl(): boolean;
  requestControl(): void;
  releaseControl(): void;
  /** Sends input to the page; false unless this viewer holds control. */
  sendInput(input: LiveInput | LiveInput[]): boolean;
  onControl(fn: (s: { holder: number | null; you: boolean }) => void): () => void;
  /** Controller only: open a URL (`example.com` means https), or go back/forward/reload. */
  navigate(url: string): boolean;
  back(): boolean;
  forward(): boolean;
  reload(): boolean;
  /** Controller only: set the page's viewport (CSS px). Done automatically to fit this viewer. */
  setViewport(w: number, h: number): boolean;
  /** The address bar's URL: a navigation this viewer started shows its URL until it commits
   *  (or fails or is stopped), like a browser's address bar. */
  url(): string;
  /** A navigation this viewer started has not committed yet. */
  loading(): boolean;
  /** Diagnostics: the pending navigation and the current document epoch. */
  debugNav(): unknown;
  /** Diagnostics: assets the shown state waits for (stylesheet texts first). */
  debugAssets(): unknown;
  /** Stops the page's loading (the browser's stop button). */
  stop(): boolean;
  /** Why the last navigation failed, if it did. */
  navError(): string | null;
}

const wallNow = (): number => performance.timeOrigin + performance.now();

const enc = (type: number, json: unknown): Uint8Array => {
  const body = new TextEncoder().encode(JSON.stringify(json));
  const out = new Uint8Array(5 + body.length);
  out[0] = type;
  out.set(body, 5);
  return out;
};

/** A frame's JSON; a gzip frame inflates with the files' bound (min(64× its size, 512 MiB)). */
async function jsonOf(p: Uint8Array): Promise<string> {
  if (p[0] !== 0x1f || p[1] !== 0x8b) return new TextDecoder().decode(p);
  return new TextDecoder().decode(await decodeAssetBytes(p, "gzip"));
}

const percentile = (xs: number[], q: number): number => {
  if (!xs.length) return 0;
  const s = [...xs].sort((a, b) => a - b);
  return s[Math.min(s.length - 1, Math.floor(q * s.length))];
};

// ---- content-addressed asset cache (IndexedDB) -------------------------------------------

type Db = IDBDatabase | null;
const req = <T>(r: IDBRequest<T>): Promise<T> =>
  new Promise((ok, err) => {
    r.onsuccess = () => ok(r.result);
    r.onerror = () => err(r.error);
  });

async function openCache(): Promise<Db> {
  try {
    const r = indexedDB.open("domcast-assets", 1);
    r.onupgradeneeded = () => r.result.createObjectStore("a");
    return await req(r);
  } catch {
    return null;
  }
}
const store = (db: IDBDatabase, mode: IDBTransactionMode) => db.transaction("a", mode).objectStore("a");

const REF = /dcast:\/\/a\/([0-9a-f]{16})/g;

/** A font (712 bytes, scripts/blank-font.py) whose one glyph, for every character (an emoji with a variation selector too),
 *  draws nothing and takes no room. */
const BLANK = "AAEAAAAKAIAAAwAgT1MvMkEYP0MAAAEoAAAAYGNtYXBHZD8jAAABkAAAANBnbHlmAAAAAAAAAmgAAAABaGVhZF8WQOAAAACsAAAANmhoZWEAAQACAAAA5AAAACRobXR4AAAAAAAAAYgAAAAGbG9jYQAAAAAAAAJgAAAABm1heHAAAwACAAABCAAAACBuYW1lAKdqyAAAAmwAAAA8cG9zdAADAAAAAAKoAAAAIAABAAAAAQAA1RZGQF8PPPUAAwPoAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAwACAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAABAAEAAAACAAAAAAAAAAAAAgAAAAAAAAAAAAAAAAAAAAAAAwAAAZAABQAEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAPz8/PwAAACD//wAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAgAAAAAAAAAAAAAAAAAAIAAAAFAAAAFAADAAoAAAC0AA4AAACgAAAAAgD+DgAAACAAAAAAAP4PAAAAIAAAAAAAAAAfAAAg3wAgAP8AIQD/ACIA/wAjAP8AJAD/ACUA/wAmAP8AJwD/ACgA/wApAP8AKgD/ACsA/wAsAP8ALQD/AC4A/wAvAP8AMAD/ADEA/wAyAP8B8AD/AfEA/wHyAP8B8wD/AfQA/wH1AP8B9gD/AfcA/wH4AP8B+QD/AfoA/wANAAAAAAAcAAAAAAAAAAEAAAAgABD//wAAAAEAAAAAAAAAAAAAAAAAAAAEADYAAQAAAAAAAQABAAAAAQAAAAAAAgABAAEAAwABBAkAAQACAAIAAwABBAkAAgACAARiUgBiAFIAAwAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==";

/**
 * Live player for a `domcast rec --stream` WebSocket. Same API as `createPlayer`, plus live
 * stats, rejoin, and takeover. Importing this module also makes `createPlayer(el, { src:
 * "ws://..." })` and `<domcast-player src="ws://...">` use it.
 */
export async function createLivePlayer(mountEl: HTMLElement, opts: LiveOptions): Promise<LivePlayer> {
  const doc: DcastDocument = {
    v: 1,
    meta: { createdAt: "", generator: "domcast-stream", title: "", url: "", viewport: { w: 1280, h: 800, dpr: 1 }, colorScheme: "light", durationMs: 0, pages: [] },
    assets: {},
    events: [],
  };
  const assetUrls = new Map<string, string>();
  const cssTexts = new Map<string, string>();
  const assets = new LateAssets(assetUrls);
  const decoded: DecodedDcast = {
    doc,
    flags: 0,
    assetUrls,
    cssTexts,
    dispose: () => {
      for (const u of assetUrls.values()) URL.revokeObjectURL(u);
    },
  };
  const db: Db = opts.cache === false || typeof indexedDB === "undefined" ? null : await openCache();
  const cached = new Set<string>(db ? ((await req(store(db, "readonly").getAllKeys()).catch(() => [])) as string[]) : []);

  let ws: WebSocket | null = null;
  let destroyed = false;
  let ended = false;
  let connected = false;
  let live = true;
  let lastSeq = -1;
  let joinSeq = 0;
  let t0: number | null = null;
  let offset = 0; // server wall clock - client wall clock
  let bestRtt = Infinity;
  let rtt = 0;
  let canControl = false;
  let pageUrl = "";
  let hasControl = false;
  // This viewer asked for control: ask again after a reconnect, unless someone else took it.
  let wantControl = false;
  // The address bar's intent: navigation `s` (typed `url`) shows, loading, until its commit:
  // published after the server ran it (seq > `from`, from NAV_RESULT) and of its kind: a new
  // document; or a same-document URL change (pushState, fragment) when the navigation is not a
  // new document or lands on its target (an SPA history entry). The old page changing its URL
  // meanwhile does not end it. Commits that arrive before NAV_RESULT are kept and judged when it
  // lands: an older state never overwrites a newer intent.
  type Commit = { seq: number; doc: boolean; url: string };
  let pendingNav: { s: number; url: string | null; at: number; to: { from: number; newDoc: boolean; url: string | null } | null; commits: Commit[] } | null = null;
  const commits = (to: { from: number; newDoc: boolean; url: string | null }, c: Commit): boolean =>
    c.seq > to.from && (c.doc || !to.newDoc || (to.url !== null && sameUrl(c.url, to.url)));
  let navError: string | null = null;
  let retry = 0;
  const latencies: number[] = [];
  const trace: LiveTrace = { inputs: [], frames: [], assets: [] };
  const assetFirst = new Map<string, number>();
  /** Assets with pieces received and not yet handled (queued, decoding): count by hash. */
  const arriving = new Map<string, number>();
  let receivedBytes = 0;
  let ackedBytes = 0;
  let gotTimer = 0;
  const parts = new Map<number, { buf: Uint8Array; got: number }>();
  const sendGot = (): void => {
    clearTimeout(gotTimer);
    gotTimer = 0;
    ackedBytes = receivedBytes;
    send(enc(GOT, { n: receivedBytes }));
  };
  const sentAtRef: { m: Map<number, number> | null } = { m: null };
  const traffic: Array<[number, number, number]> = []; // [wall ms, bytes, events]
  const partial = new Map<string, { mime: string; buf: Uint8Array; got: number }>();
  const controlFns = new Set<(s: { holder: number | null; you: boolean }) => void>();
  let chain: Promise<void> = Promise.resolve();
  let player: (DomcastPlayer & LiveHooks) | null = null;
  let afterApply: () => void = () => {};
  // The replica's CSS engine runs transitions natively (see the renderer's baseCss), as Chrome
  // does on the page: for the viewer's own pointer state and for the page's changes alike (a
  // class toggled by the page slides in here as there, one RTT later). The page's recorded
  // transitions are never replayed on top (media.ts), and its pointer state is never applied
  // (the viewer's own is). Only a write redone because its asset landed late is no change of the
  // page: the transitions it starts end at once.
  const transitions = (): Animation[] => {
    if (!player) return [];
    const renderer = player.renderer;
    const out: Animation[] = [];
    // The shown document and the newest one (recorded changes), if a next document is being
    // built, with the newest one's frames.
    for (const d of new Set([renderer.onScreen.contentDocument, renderer.getDoc(), ...renderer.frameDocs()])) {
      if (!d) continue;
      // Style is computed first, so the transitions what was just written starts exist.
      if (d.documentElement) getComputedStyle(d.documentElement).color;
      for (const a of d.getAnimations?.() ?? []) if ("transitionProperty" in a) out.push(a);
    }
    return out;
  };
  assets.redo = (writes) => {
    const before = new Set(transitions());
    writes();
    for (const a of transitions()) if (!before.has(a)) a.finish();
  };
  let firstState: () => void = () => {};
  const gotState = new Promise<void>((ok) => (firstState = ok));

  const send = (b: Uint8Array): void => {
    if (ws && ws.readyState === 1) ws.send(b);
  };
  let mediaLoad: Promise<void> | null = null;
  /** The media track (tile frames, sound) as it arrives; the media module consumes it. */
  const mediaTrack: DcastEvent[] = [];
  // The page has pixels, media or sound: the media module joins the player, in live mode (a
  // stream starts on whatever page, so this is decided as events come, not at mount like a file).
  const startMedia = (): void => {
    const r = player?.renderer;
    if (mediaLoad || !r) return;
    mediaLoad = loadMedia(opts.mediaModule).then((m) => {
      if (m && !destroyed) r.media = m.create({ doc, assetUrls, byId: (id) => r.byId(id), leaving: () => r.leaving, anims: () => r.animations(), live: mediaTrack });
      else if (!m) console.error("domcast: media.min.js not loaded: no video, canvas or sound");
      if (live && player) void player.seek(head());
    });
  };
  const head = (): number => (doc.events.length ? doc.events[doc.events.length - 1][0] : 0);

  // Frames never wait for their assets. A write that uses an asset still on the way is done
  // again when it lands (the renderer indexes those writes by hash). A stylesheet's text is a
  // `text/css` asset like any other.
  const arrivedLog: string[] = [];
  // A platform font comes first as a subset that draws the page's text as the whole file does,
  // then maybe as larger ones, then whole (Infinity): the version here, by hash.
  const subsets = new Map<string, number>();
  /** The version that has what `assets.lacks` says is missing. */
  const lacksUntil = new Map<string, number>();
  const addSubset = async (hash: string, blob: Blob, v: number): Promise<void> => {
    const old = assetUrls.get(hash);
    // (Older than the one here, or than the whole file.)
    if (old && !(v > (subsets.get(hash) ?? Infinity))) return;
    const url = URL.createObjectURL(blob);
    subsets.set(hash, v);
    assetUrls.set(hash, url);
    const done = (): void => {
      if (v >= (lacksUntil.get(hash) ?? 0)) assets.lacks.delete(hash);
      assets.arrived(hash);
      landed();
      if (gated()) gateSoon();
      holdText(); // (it may have what is held)
    };
    if (old) {
      const renderer = player?.renderer;
      if (renderer) await assets.swapFont(new Set([renderer.onScreen.contentDocument, renderer.getDoc(), ...renderer.frameDocs()].filter((d) => !!d) as Document[]), old, url);
      URL.revokeObjectURL(old);
    }
    done();
  };
  const addAsset = async (hash: string, blob: Blob, bytes?: Uint8Array): Promise<void> => {
    arrivedLog.push(`${hash}:${blob.type}:${assetUrls.has(hash) ? "dup" : "new"}`);
    if (subsets.has(hash)) return addSubset(hash, blob, Infinity);
    if (assetUrls.has(hash)) {
      // Sent again because we asked (WANT): whatever waits for it is redone.
      assets.arrived(hash);
      if (gated()) gateSoon();
      return;
    }
    assetUrls.set(hash, URL.createObjectURL(blob));
    // Video frames and sound are played as they land, not when a state needs them.
    if (/^(video\/x-dcast-tile|audio\/x-dcast-opus)$/.test(blob.type)) return void player?.renderer.media?.pump?.();
    if (blob.type.startsWith("text/css")) cssTexts.set(hash, bytes ? new TextDecoder().decode(bytes) : await blob.text());
    assets.arrived(hash);
    landed();
    if (gated()) gateSoon();
  };

  // Tells the server which missing assets the shown state uses, stylesheet texts first, then
  // in document order. Once per animation frame, only when the list changed.
  let wantRaf = 0;
  let asked = "";
  const askWant = (): void => {
    wantRaf = 0;
    // (One whose pieces are here, not yet handled or decoded, is not asked for again.)
    const want = assets.missing().filter((h) => !arriving.has(h)).slice(0, 512);
    const key = want.join();
    // `n`: what this viewer has received, so the server can tell an asset on its way from a
    // lost one.
    if (want.length && key !== asked) send(enc(WANT, { want, n: receivedBytes }));
    asked = key;
  };

  // A new document is shown once its layout is the page's (stylesheets, fonts in use): the
  // renderer's gate, the same as for files. It is checked again as assets land.
  const gated = (): boolean => !!player?.renderer.gated;
  // A new document is built out of sight and replaces the one shown when its gate opens: the
  // input goes to the document shown, the page's state to the newest.
  const swapping = (): boolean => !!player && player.renderer.iframe !== player.renderer.onScreen;
  const shownDoc = (): Document | null | undefined => player?.renderer.onScreen.contentDocument;
  const styleGate = (): void => {
    player?.renderer.gate();
    // Whatever the gate waits on is asked for (the server may not have sent it with the frame).
    if (gated() && !wantRaf) wantRaf = requestAnimationFrame(askWant);
  };
  // Assets land in bursts: the gate (a style and layout pass of the new document) looks again
  // once per frame, after the writes they redo.
  let gateRaf = 0;
  const gateSoon = (): void => {
    gateRaf ||= requestAnimationFrame(() => requestAnimationFrame(() => {
      gateRaf = 0;
      styleGate();
    }));
  };

  // A frame is applied together with its render-blocking closure: the stylesheet texts it
  // sets and the fonts they use. Until those are here (or MISSING) it is held, and the frames
  // after it with it, in order: the replica never shows a state the page never showed. The
  // current state stays as it is meanwhile (local echo keeps working); assets come on their
  // own chain.
  let assetChain: Promise<void> = Promise.resolve();
  const arrivals: Array<() => void> = [];
  const landed = (): void => {
    for (const w of arrivals.splice(0)) w();
  };
  const newKf = (seq: number): void => {
    if (seq > latestKf) {
      latestKf = seq;
      // Pieces of a frame before it (the server dropped the rest: it is superseded) go too.
      for (const k of parts.keys()) if (k < seq) parts.delete(k);
      landed();
    }
  };
  const SHEET_REF = /"(?:css"\s*:\s*|#t",)"dcast:\/\/a\/([0-9a-f]{16,64})"/g;
  const FONT_FACE = /@font-face\s*\{[^}]*\}/g;
  // The newest keyframe received: a frame before it is superseded (the keyframe is the whole
  // state), so a frame held for its closure stops waiting when one arrives, as a browser
  // abandons the old page's loads on a navigation.
  let latestKf = -1;
  /** What the frames of the newest document refer to: the server sends nothing for an older one,
   *  so a font only that one used (its `lacks` stay) must not hold a frame. */
  let docRefs = new Set<string>();
  /** The characters past Latin-1 (which every subset has) in the newest document's frames. */
  let drawn = new Set<string>();
  const inDoc = (font: string): boolean => docRefs.has(font) || [...docRefs].some((h) => cssTexts.get(h)?.includes(font));
  const closure = async (text: string, superseded: () => boolean): Promise<void> => {
    const sheets = [...new Set([...text.matchAll(SHEET_REF)].map((m) => m[1]))];
    const faces = (css: string, lacking: string[]): void => {
      for (const face of css.matchAll(FONT_FACE)) for (const m of face[0].matchAll(REF_ANY)) if (!assetUrls.has(m[1]) && !assets.isGone(m[1])) lacking.push(m[1]);
    };
    for (;;) {
      if (superseded()) return;
      // The frame's own font rules (its platform `fonts`, inline) and its sheets' ones.
      const lacking: string[] = [];
      faces(text, lacking);
      // New text with a character a font's subset lacks: which font draws it is known only once
      // it is applied, so the larger subsets of all of them come first.
      for (const [h, chars] of assets.lacks) if ([...chars].some((c) => text.includes(c)) && inDoc(h)) lacking.push(h);
      for (const h of sheets) {
        if (assets.isGone(h)) continue;
        const css = cssTexts.get(h);
        if (css === undefined) {
          lacking.push(h);
          continue;
        }
        faces(css, lacking);
      }
      if (!lacking.length) return;
      assets.need(lacking);
      if (!wantRaf) wantRaf = requestAnimationFrame(askWant);
      await new Promise<void>((r) => arrivals.push(r));
    }
  };
  const REF_ANY = /dcast:\/\/a\/([0-9a-f]{16,64})/g;

  // Assets the server skipped because we announced them: load from the cache before applying.
  const ensureAssets = async (text: string, evs: DcastEvent[]): Promise<void> => {
    if (!db) return;
    const want = new Set<string>();
    for (const m of text.matchAll(REF)) want.add(m[1]);
    for (const e of evs) if (e[1] === "can") want.add(e[2].asset);
    await Promise.all(
      [...want]
        .filter((h) => !assetUrls.has(h) && cached.has(h))
        .map(async (h) => {
          const v = (await req(store(db, "readonly").get(h)).catch(() => undefined)) as Blob | undefined;
          if (v) await addAsset(h, v);
        }),
    );
  };

  // ---- Local prediction (STREAM.md "Local-first replica") ---------------------------------
  // The replica shows typing and wheel scrolling at once. Each prediction is an op tagged
  // with the seq of the input that causes it on the page. On every state frame the predicted
  // properties are set from the page's own values, then the ops the page has not acked yet
  // are re-applied in seq order. Ops never build on earlier predictions, only on remote state,
  // so once input stops the replica equals the page.
  // Scrolling is the viewer's own: a scroller the user wheels moves natively (the OS's deltas,
  // momentum and overscroll) and is held, so no frame moves it, until the page has acked every
  // wheel input aimed at it and the local scroll has ended. Then it takes the page's offset,
  // which is the same unless the page itself moved or clamped it.
  /** `pv`: the value this viewer showed right after the op (what the page should ack). */
  /** `word`: an input method's.
   *  An edit is anchored to the text after it (`tail` chars), so typing at the end stays at
   *  the end whatever the page's value is when it is re-applied. */
  type EditOp = { k: "edit"; s: number; id: number; tail: number; del: number; ins: string; base: string; pv: string; word?: boolean };
  type ScrollOp = { k: "scroll"; s: number; id: number };
  /** An option chosen in the viewer's own picker of a `<select>` (the browser draws pickers). */
  type ChoiceOp = { k: "choice"; s: number; id: number; i: number };
  type Op = EditOp | ScrollOp | ChoiceOp;
  const UNSENT = Number.POSITIVE_INFINITY;
  let ops: Op[] = [];
  let epoch = -1;
  const remoteVal = new Map<number, string>();
  const remoteScroll = new Map<number, [number, number]>();
  const remoteSel = new Map<number, number>();
  const predicted = new Map<string, string>();
  /** Scrollers the user is scrolling (to their ids), those of them still moving locally, and
   *  those scrolled by the wheel (the page gets the wheel, not the offsets). */
  const held = new Map<Element, number>();
  const moving = new Set<Element>();
  const wheeled = new Set<Element>();
  let remoteFocus: number | null = null;
  let composingId: number | null = null;
  let ackNext: { s: number; seq: number } | null = null;
  const pstats: PredictionStats = { recent: [], edits: { made: 0, checked: 0, corrected: 0 }, scrolls: { made: 0, checked: 0, corrected: 0 }, pending: 0 };

  const state = new LiveState();
  const track = (e: DcastEvent): void => {
    if (e[1] === "kf") {
      const f = e[2].frame;
      if (e[2].epoch !== epoch) {
        // A new document: ops target the old one's nodes and are dropped.
        epoch = e[2].epoch;
        ops = [];
        predicted.clear();
        held.clear();
        moving.clear();
        wheeled.clear();
        remoteFocus = null;
        followedFocus = null;
        holding.clear();
      }
      remoteVal.clear();
      remoteScroll.clear();
      for (const i of f.inputs || []) {
        if (i.val != null) remoteVal.set(i.id, i.val);
        if (i.sel != null) remoteSel.set(i.id, i.sel);
      }
      remoteScroll.set(0, [f.scroll[0], f.scroll[1]]);
    } else if (e[1] === "inp" && (e[2].val != null || e[2].sel != null)) {
      if (e[2].val != null) remoteVal.set(e[2].id, e[2].val);
      if (e[2].sel != null) remoteSel.set(e[2].id, e[2].sel);
    }
    else if (e[1] === "scr") remoteScroll.set(e[2].id, [e[2].x, e[2].y]);
    else if (e[1] === "ptr" && e[2].focus !== undefined) remoteFocus = e[2].focus ?? null;
  };

  const rnode = (id: number): Node | null => (player ? (player as unknown as { node(i: number): Node | null }).node(id) : null);
  const rid = (n: Node): number | null => (player ? (player as unknown as { nodeId(x: Node): number | null }).nodeId(n) : null);

  const ackUpTo = (s: number): void => {
    const acked = ops.filter((o) => o.s <= s);
    ops = ops.filter((o) => o.s > s);
    // Corrections: the page's acked value differs from what this viewer predicted.
    // Edits: at each ack, the value predicted after the last acked op vs the page's value.
    const lastEdit = new Map<number, EditOp>();
    for (const o of acked) if (o.k === "edit") lastEdit.set(o.id, o);
    for (const [id, o] of lastEdit) {
      pstats.edits.checked++;
      if (remoteVal.get(id) !== o.pv) {
        pstats.edits.corrected++;
        pstats.recent.push({ shown: o.pv, page: remoteVal.get(id) });
        if (pstats.recent.length > 20) pstats.recent.shift();
      }
    }
    release();
    followFocus();
  };

  /** A held scroller with no wheel input pending and no local scroll running takes the page's
   *  offset (a correction if it differs from the one the viewer scrolled to). */
  const release = (): void => {
    for (const [el, id] of held) {
      if (moving.has(el) || ops.some((o) => o.k === "scroll" && o.id === id)) continue;
      held.delete(el);
      wheeled.delete(el);
      const r = remoteScroll.get(id);
      if (!r) continue;
      pstats.scrolls.checked++;
      if (Math.round(el.scrollLeft) !== Math.round(r[0]) || Math.round(el.scrollTop) !== Math.round(r[1])) {
        pstats.scrolls.corrected++;
        el.scrollTo({ left: r[0], top: r[1], behavior: "instant" as ScrollBehavior });
      }
    }
  };

  // Editing focus is page state: once nothing is pending, the replica's editing focus is the
  // page's focused element if typing there is predicted, otherwise the offscreen keyboard.
  let followedFocus: number | null = null;
  let keyboard: HTMLElement | null = null;
  const followFocus = (): void => {
    if (ops.length || composingId !== null || remoteFocus === followedFocus || !hasControl) return;
    const rd = player?.renderer.getDoc();
    if (!rd) return;
    const want = remoteFocus === null ? null : (rnode(remoteFocus) as HTMLElement | null);
    // The focused element may land in a later frame than the focus change: retry until then.
    if (remoteFocus !== null && !want) return;
    followedFocus = remoteFocus;
    const active = deepActive(rd);
    if (want && predictable(want)) {
      if (active !== want) want.focus({ preventScroll: true });
    } else if (predictable(active)) keyboard?.focus({ preventScroll: true });
  };

  // Which font draws a character the page has not shown yet is known here only when the font list
  // says so with what is here (`faceHere`). Then it is painted at once. Else a font here may be a
  // subset without it, and one the page falls back to is not here at all: the character has its
  // place in the text (value, caret) but is not painted, until the page's own frame brings it,
  // with the font it needs (`closure`). The rest is as before.
  /** A face of `d` with the blank font's bytes, for the characters `range`. */
  const blank = (d: Document, family: string, range: string): FontFace => {
    const face = new (d.defaultView as unknown as typeof globalThis).FontFace(family, Uint8Array.from(atob(BLANK), (c) => c.charCodeAt(0)), { unicodeRange: range });
    d.fonts.add(face);
    return face;
  };
  /** By document: a canvas that draws with its fonts, over a blank font for all it has not. */
  const probes = new WeakMap<Document, CanvasRenderingContext2D>();
  /** Whether the face the page draws `text` in, in `el`, is here and has it. The page takes the
   *  first family of the list that has it, so each one before must be here whole without it (or
   *  be known to be nowhere: `dc-none`), and the one that has it must be the one for this weight
   *  and style. What a family has is the browser's answer, whatever the file: drawn with that
   *  family over the blank font, it leaves something. */
  const faceHere = (el: Element, text: string): boolean => {
    // (An emoji's font is not the list's first that has it.)
    if (/\p{Emoji_Presentation}|[\u200d\ufe0f]/u.test(text)) return false;
    const d = el.ownerDocument;
    const cs = getComputedStyle(el);
    let x = probes.get(d);
    if (!x) {
      blank(d, "dc-blank", "U+0-10FFFF");
      probes.set(d, (x = d.createElement("canvas").getContext("2d")!));
    }
    const rules = [...d.styleSheets].flatMap((s) => {
      try {
        return [...s.cssRules].filter((r) => r.constructor.name === "CSSFontFaceRule") as CSSFontFaceRule[];
      } catch {
        return [];
      }
    });
    const parts = [...subsets].flatMap(([h, v]) => (v < Infinity ? [assetUrls.get(h)!] : []));
    // (In either case: `text-transform`.)
    const chars = [...new Set(text + text.toUpperCase() + text.toLowerCase())];
    for (const [name] of cs.fontFamily.matchAll(/"(?:\\.|[^"\\])*"|[^\s,][^,]*/g)) {
      const fam = unquote(name);
      const mine = rules.filter((r) => unquote(r.style.getPropertyValue("font-family")) === fam);
      if (!mine.length) return false;
      if (mine.every((r) => r.cssText.includes('local("dc-none")'))) continue;
      const font = `${cs.fontStyle} ${cs.fontWeight} 32px ${name}`;
      if (!d.fonts.check(font, text)) return false;
      x.font = `${font},dc-blank`;
      const has = chars.filter((c) => {
        const m = x.measureText(c);
        return m.width > 0 || m.actualBoundingBoxAscent + m.actualBoundingBoxDescent > 0;
      });
      if (has.length === chars.length)
        // A platform font is mapped by the faces the page has used: this one is of the text's own
        // weight and style, or the page may have another.
        return mine.some((r) => {
          if ((r.parentStyleSheet?.ownerNode as Element | null)?.hasAttribute("data-dc-base") !== true) return true;
          const [lo, hi = lo] = r.style.getPropertyValue("font-weight").split(" ").map((w) => ({ normal: 400, bold: 700 })[w] ?? +w);
          return +cs.fontWeight >= lo && +cs.fontWeight <= hi && (r.style.getPropertyValue("font-style") || "normal").split(" ")[0] === cs.fontStyle.split(" ")[0];
        });
      if (has.length || mine.some((r) => r.cssText.includes("dcast://a/") || parts.some((u) => r.cssText.includes(u)))) return false;
    }
    return false;
  };
  /** Inputs with such text: their `style` before and with the blank font put first for it. */
  const holding = new Map<HTMLElement, { chars: string; face: FontFace; was: string | null; now: string | null }>();
  const undrawn = (c: string): boolean => c > "\xff" && (!drawn.has(c) || [...assets.lacks].some(([h, chars]) => chars.includes(c) && inDoc(h)));
  const holdText = (): void => {
    const want = new Map<HTMLElement, string>();
    for (const o of ops) {
      const fresh = o.k === "edit" ? [...o.ins].filter(undrawn) : [];
      const el = o.k === "edit" && fresh.length && (rnode(o.id) as HTMLInputElement | null);
      if (!el) continue;
      // Whole characters as read (a letter and its marks): a browser draws each in one font.
      const segments = new Set(Array.from(new Intl.Segmenter().segment(el.value), (s) => s.segment));
      const held = [...segments].filter((g) => fresh.some((c) => g.includes(c)) && !faceHere(el, g));
      // An input method's word goes, and comes back, whole (but for letters the rest has too).
      const rest = el.value.replace(o.ins, "").toLowerCase();
      if (held.length && o.word) held.push(...[...o.ins].filter((c) => !rest.includes(c.toLowerCase())));
      if (held.length) want.set(el, (want.get(el) ?? "") + held.join(""));
    }
    for (const [el, h] of holding) {
      // (A `style` the page wrote meanwhile is the page's.)
      const kept = el.getAttribute("style") === h.now;
      if (kept && want.get(el) === h.chars) {
        want.delete(el);
        continue;
      }
      holding.delete(el);
      el.ownerDocument.fonts.delete(h.face);
      if (kept) h.was === null ? el.removeAttribute("style") : el.setAttribute("style", h.was);
    }
    for (const [el, chars] of want) {
      const d = el.ownerDocument;
      // (In either case: `text-transform`.)
      const range = [...new Set(chars + chars.toUpperCase() + chars.toLowerCase())].map((c) => `U+${c.codePointAt(0)!.toString(16)}`).join();
      const face = blank(d, "dc-hold", range);
      const was = el.getAttribute("style");
      el.style.setProperty("font-family", `dc-hold,${getComputedStyle(el).fontFamily}`, "important");
      holding.set(el, { chars, face, was, now: el.getAttribute("style") });
    }
  };

  /** Sets every predicted property to the page's value plus the ops not acked yet. */
  const reconcile = (touched: Iterable<string> = []): void => {
    const keys = new Set<string>(touched);
    for (const o of ops) keys.add(`${o.k}:${o.id}`);
    for (const key of keys) {
      const [k, idStr] = key.split(":");
      const id = +idStr;
      const mine = ops.filter((o) => o.k === k && o.id === id);
      if (k === "edit") {
        const el = rnode(id) as HTMLInputElement | HTMLTextAreaElement | null;
        if (!el || id === composingId || typeof el.value !== "string") continue;
        let v = remoteVal.get(id) ?? (mine[0] as EditOp | undefined)?.base ?? el.value;
        let caret = -1;
        for (const o of mine as EditOp[]) {
          const at = Math.max(0, v.length - o.tail - o.del);
          v = v.slice(0, at) + o.ins + v.slice(Math.min(v.length, at + o.del));
          caret = at + o.ins.length;
        }
        if (el.value !== v) {
          const root = el.getRootNode() as Document | ShadowRoot;
          const focused = root.activeElement === el;
          const [a, b] = [el.selectionStart ?? v.length, el.selectionEnd ?? v.length];
          el.value = v;
          if (focused) {
            const c = caret >= 0 ? caret : Math.min(a, v.length);
            el.setSelectionRange(c, caret >= 0 ? c : Math.min(b, v.length));
          }
        }
        if (mine.length) predicted.set(key, v);
      } else if (k === "choice") {
        const el = rnode(id) as HTMLSelectElement | null;
        const want = mine.length ? (mine[mine.length - 1] as ChoiceOp).i : remoteSel.get(id);
        if (el && want !== undefined && el.selectedIndex !== want) el.selectedIndex = want;
      }
    }
    holdText();
    pstats.pending = ops.length;
  };

  // Shadow DOM: the focused element is the deepest active one (a document's activeElement
  // stops at the shadow host), and an event's own target is the first of its composed path
  // (listeners on the document see it retargeted to the host).
  const deepActive = (d: Document): Element | null => {
    let a = d.activeElement;
    while (a?.shadowRoot?.activeElement) a = a.shadowRoot.activeElement;
    return a;
  };
  const origin = (e: Event): Element => ((e.composedPath?.()[0] as Element | undefined) ?? (e.target as Element));

  const predictable = (el: Element | null): el is HTMLInputElement | HTMLTextAreaElement => {
    if (!el) return false;
    const t = el.tagName;
    if (t === "TEXTAREA") return !(el as HTMLTextAreaElement).readOnly && !(el as HTMLTextAreaElement).disabled;
    if (t !== "INPUT") return false;
    const i = el as HTMLInputElement;
    return /^(text|search|email|url|tel|password|)$/.test(i.type) && !i.readOnly && !i.disabled;
  };

  /** Media (tile frames, sound) is its own track, in capture order, for the media module: never
   *  in the state timeline, and never behind a state frame on its way or held for its closure. */
  const onMedia = (data: ArrayBuffer): void => {
    const now = wallNow();
    for (const e of JSON.parse(new TextDecoder().decode(new Uint8Array(data, 5))) as DcastEvent[]) {
      mediaTrack.push(e);
      if (t0 !== null) latencies.push(now + offset - (t0 + e[0]));
    }
    traffic.push([now, data.byteLength, 1]);
    startMedia();
    player?.renderer.media?.pump?.();
  };

  const append = (got: DcastEvent[], seq: number, bytes: number, measure: boolean): void => {
    const now = wallNow();
    // A keyframe of the document shown patches the replica in place (see LiveState); the
    // replica is rebuilt only for a new document or what events cannot say.
    const patched = new Set<DcastEvent>();
    const evs = got.flatMap((e) => {
      const d = e[1] === "kf" && e[2].epoch === epoch && player ? state.asEvents(e) : null;
      if (!d) return [e];
      for (const x of d) patched.add(x);
      return d;
    });
    for (const e of evs) {
      // (A DRM placeholder: a tile without pixels, so without an asset.)
      if (e[1] === "tile") {
        mediaTrack.push(e);
        continue;
      }
      if (!patched.has(e)) state.apply(e);
      // A new document commits when its keyframe is applied (with its render-blocking closure):
      // the `nav` that heralds it comes first, in its own frame, and the bar and the page change
      // together. A same-document navigation commits with its `nav`.
      const spa = e[1] === "nav" && e[2].kind === "spa";
      if (pendingNav && (spa || (e[1] === "kf" && e[2].epoch !== epoch))) {
        const c = { seq, doc: e[1] === "kf", url: e[1] === "kf" ? e[2].frame.url : e[2].url };
        if (!pendingNav.to) pendingNav.commits.push(c);
        else if (commits(pendingNav.to, c)) pendingNav = null;
      }
      if (e[1] === "kf") {
        doc.meta.viewport = { ...e[2].frame.vp };
        pageUrl = e[2].frame.url;
      } else if (spa) pageUrl = e[2].url;
      else if (e[1] === "vp") doc.meta.viewport = { w: e[2].w, h: e[2].h, dpr: e[2].dpr };
      track(e);
      doc.events.push(e);
      if (measure && t0 !== null) latencies.push(now + offset - (t0 + e[0]));
    }
    if (latencies.length > 2000) latencies.splice(0, latencies.length - 2000);
    traffic.push([now, bytes, evs.length]);
    lastSeq = Math.max(lastSeq, seq);
    doc.meta.durationMs = Math.max(doc.meta.durationMs, head());
    if (!player) return;
    if (evs.some(needsMedia)) startMedia();
    player.renderer.reindex();
    if (live) void player.seek(head());
    if (gated()) styleGate();
    if (!wantRaf) wantRaf = requestAnimationFrame(askWant);
    afterApply();
    // The page's values just landed: apply an ack that names this frame, then re-apply the
    // ops still pending on top of them (atomically, before the next paint).
    const touched = new Set(ops.map((o) => `${o.k}:${o.id}`));
    if (ackNext && seq >= ackNext.seq) {
      ackUpTo(ackNext.s);
      ackNext = null;
    }
    if (touched.size || ops.length) reconcile(touched);
    followFocus();
  };

  const onFrame = async (data: ArrayBuffer, arrived: number): Promise<void> => {
    const b = new Uint8Array(data);
    if (b.length < 5) return;
    const type = b[0];
    const seq = b[1] | (b[2] << 8) | (b[3] << 16) | (b[4] << 24);
    const p = b.subarray(5);
    traffic.push([wallNow(), b.length, 0]);
    if (type === ASSET) {
      const n = p[0] | (p[1] << 8) | (p[2] << 16) | (p[3] << 24);
      const h = JSON.parse(new TextDecoder().decode(p.subarray(4, 4 + n))) as { hash: string; mime: string; off: number; total: number; enc?: string; sub?: number };
      const data = p.subarray(4 + n);
      if (!assetFirst.has(h.hash)) assetFirst.set(h.hash, arrived);
      // Pieces of different assets may interleave (a stylesheet goes ahead of a part-sent
      // image); an asset restarted from 0 (a new connection) starts over.
      const key = h.sub ? `${h.hash}#${h.sub}` : h.hash;
      let a = partial.get(key);
      if (a && h.off === 0) a = undefined;
      if (!a) partial.set(key, (a = { mime: h.mime, buf: new Uint8Array(h.total), got: 0 }));
      a.buf.set(data, h.off);
      a.got += data.length;
      if (a.got >= h.total) {
        partial.delete(key);
        trace.assets.push({ hash: h.hash, bytes: h.total, first: assetFirst.get(h.hash) ?? arrived, done: arrived, mime: h.mime, enc: h.enc });
        if (trace.assets.length > 300) trace.assets.shift();
        let bytes: Uint8Array;
        try {
          bytes = await decodeAssetBytes(a.buf, h.enc);
        } catch (e) {
          // Bytes that cannot be decoded are missing, said so, never a silent drop.
          console.warn(`domcast: asset ${h.hash} (${h.mime}) unusable: ${e}`);
          assets.unavailable(h.hash);
          if (gated()) styleGate();
          return;
        }
        const blob = new Blob([bytes as BlobPart], { type: a.mime });
        if (h.sub) return addSubset(h.hash, blob, h.sub);
        await addAsset(h.hash, blob, bytes);
        if (db && !cached.has(h.hash)) {
          cached.add(h.hash);
          try {
            store(db, "readwrite").put(blob, h.hash);
          } catch {
            /* quota or closed: the cache is best-effort */
          }
        }
      }
      return;
    }
    const text = await jsonOf(p);
    const v = JSON.parse(text);
    switch (type) {
      case HELLO: {
        offset = v.serverTime - wallNow();
        t0 = v.t0 ?? t0;
        joinSeq = v.seqHead;
        canControl = !!v.canControl;
        if (v.meta) {
          doc.meta.url = v.meta.url;
          doc.meta.title = v.meta.title;
          doc.meta.viewport = v.meta.viewport;
          doc.meta.colorScheme = v.meta.colorScheme;
        }
        break;
      }
      case KF:
      case EVENTS: {
        const evs: DcastEvent[] = type === KF ? [v] : v;
        await ensureAssets(text, evs);
        const superseded = (): boolean => seq < latestKf;
        // A new document (and what follows it until it is shown) waits at the renderer's gate,
        // out of sight: the page shown is not held. Frames of the document shown wait for their
        // stylesheets and fonts here.
        const newDoc = type === KF && (evs[0][2] as { epoch: number }).epoch !== epoch;
        if (newDoc) docRefs = new Set();
        for (const m of text.matchAll(REF_ANY)) docRefs.add(m[1]);
        if (!newDoc && !(type === EVENTS && swapping())) await closure(text, superseded);
        if (superseded()) break;
        if (newDoc) drawn = new Set();
        for (const c of text.match(/[^\0-\xff]/gu) ?? []) drawn.add(c);
        if (t0 === null && type === KF) t0 = wallNow() + offset - evs[0][0];
        append(evs, seq, b.length, type === EVENTS && seq > joinSeq);
        if (t0 !== null) {
          const f = { seq, emit: t0 + Math.max(...evs.map((e) => e[0])) - offset, arrived, applied: wallNow(), painted: 0, bytes: b.length };
          trace.frames.push(f);
          if (trace.frames.length > 200) trace.frames.shift();
          requestAnimationFrame(() => (f.painted = wallNow()));
        }
        if (evs.some((e) => e[1] === "kf")) firstState();
        break;
      }
      case FONT:
        if ((subsets.get(v.hash) ?? Infinity) >= v.sub || !v.lacks) assets.lacks.delete(v.hash);
        else {
          assets.lacks.set(v.hash, v.lacks);
          lacksUntil.set(v.hash, v.sub);
        }
        break;
      case PING:
        if (v.t0 != null) t0 = v.t0;
        send(enc(PONG, { serverTime: v.serverTime, clientTime: wallNow() }));
        break;
      case PONG: {
        const now = wallNow();
        rtt = now - v.clientTime;
        // Keep the offset from the fastest round trip (least queueing error).
        if (rtt <= bestRtt * 1.5) {
          bestRtt = Math.min(bestRtt, rtt);
          offset = v.serverTime - (v.clientTime + now) / 2;
        }
        break;
      }
      case END:
        ended = true;
        doc.meta.durationMs = Math.max(head(), v.durationMs || 0);
        player?.renderer.reindex();
        firstState();
        break;
      case INPUT_TIMING: {
        const sent = sentAtRef.m?.get(v.s);
        if (sent !== undefined) {
          trace.inputs.push({ s: v.s, sent, recv: v.recv - offset, disp: v.disp - offset });
          if (trace.inputs.length > 200) trace.inputs.shift();
        }
        break;
      }
      case ACK: {
        if (v.seq == null || v.seq <= lastSeq) {
          const touched = new Set(ops.map((o) => `${o.k}:${o.id}`));
          ackUpTo(v.s);
          reconcile(touched);
        } else ackNext = { s: v.s, seq: v.seq };
        break;
      }
      case MISSING:
        for (const h of v.missing ?? []) assets.unavailable(h);
        landed();
        if (gated()) styleGate();
        break;
      case NAV_RESULT:
        if (pendingNav && v.s === pendingNav.s) {
          if (!v.ok) navError = v.error || "navigation failed";
          const to = { from: v.from ?? -1, newDoc: !!v.newDoc, url: v.url ?? null };
          if (!v.ok || pendingNav.commits.some((c) => commits(to, c))) pendingNav = null;
          else {
            pendingNav.to = to;
            pendingNav.commits = [];
          }
        }
        break;
      case DIALOG:
        showDialog(v.dialog ?? null);
        break;
      case CONTROL_GRANT:
        hasControl = !!v.you;
        if (!v.you && v.holder != null) wantControl = false;
        for (const fn of controlFns) fn({ holder: v.holder ?? null, you: hasControl });
        break;
    }
  };

  // The page's JS dialog (alert/confirm/prompt/beforeunload) is browser UI: drawn here, the
  // controller's answer goes to the page (Page.handleJavaScriptDialog).
  let dialogEl: HTMLElement | null = null;
  const showDialog = (d: { type: string; message: string; default?: string } | null): void => {
    dialogEl?.remove();
    dialogEl = null;
    if (!d) return;
    const doc = mountEl.ownerDocument;
    const el = (tag: string, css: Partial<CSSStyleDeclaration>, text?: string): HTMLElement => {
      const x = doc.createElement(tag);
      Object.assign(x.style, css);
      if (text !== undefined) x.textContent = text;
      return x;
    };
    const veil = el("div", { position: "absolute", inset: "0", zIndex: "2147483646", background: "rgba(0,0,0,.3)", display: "flex", alignItems: "flex-start", justifyContent: "center", font: "14px system-ui,sans-serif" });
    veil.setAttribute("data-dc-dialog", d.type);
    const box = el("div", { marginTop: "60px", minWidth: "320px", maxWidth: "480px", padding: "16px", background: "#fff", color: "#111", borderRadius: "8px", boxShadow: "0 8px 30px rgba(0,0,0,.35)", whiteSpace: "pre-wrap" });
    box.setAttribute("role", "dialog");
    box.append(el("div", { marginBottom: "12px" }, d.message || (d.type === "beforeunload" ? "Leave this page? Changes may not be saved." : "")));
    const input = d.type === "prompt" ? (el("input", { width: "100%", boxSizing: "border-box", marginBottom: "12px" }) as HTMLInputElement) : null;
    if (input) {
      input.value = d.default ?? "";
      box.append(input);
    }
    const answer = (accept: boolean): void => {
      if (sendInput({ k: "dialog", accept, text: input && accept ? input.value : undefined })) showDialog(null);
    };
    const row = el("div", { display: "flex", gap: "8px", justifyContent: "flex-end" });
    const button = (label: string, accept: boolean): HTMLButtonElement => {
      const b = el("button", { padding: "4px 14px" }, label) as HTMLButtonElement;
      b.disabled = !hasControl;
      b.onclick = () => answer(accept);
      row.append(b);
      return b;
    };
    if (d.type !== "alert") button(d.type === "beforeunload" ? "Stay" : "Cancel", false);
    const ok = button(d.type === "beforeunload" ? "Leave" : "OK", true);
    box.append(row);
    veil.append(box);
    veil.addEventListener("keydown", (e) => {
      e.stopPropagation();
      if (e.key === "Enter") answer(true);
      else if (e.key === "Escape") answer(d.type === "alert");
    });
    mountEl.append(veil);
    dialogEl = veil;
    (input ?? ok).focus({ preventScroll: true });
  };

  let pinger = 0;
  const connect = (): void => {
    if (destroyed || ended) return;
    const s = opts.token ? new WebSocket(opts.src, ["domcast", opts.token]) : new WebSocket(opts.src);
    s.binaryType = "arraybuffer";
    ws = s;
    s.onopen = () => {
      connected = true;
      retry = 0;
      // Opening frame: what we have, so the server sends only what is missing.
      const have = [...new Set([...cached, ...assetUrls.keys()])].filter((h) => (subsets.get(h) ?? Infinity) === Infinity).slice(-4096);
      s.send(enc(RESUME, { lastSeq: lastSeq >= 0 ? lastSeq : null, have }));
      if (wantControl) s.send(enc(CONTROL_REQUEST, {}));
      receivedBytes = 0;
      ackedBytes = 0;
      parts.clear();
      send(enc(GOT, { n: 0 }));
      send(enc(PING, { clientTime: wallNow() }));
    };
    s.onmessage = (m) => {
      const arrived = wallNow();
      const data = m.data as ArrayBuffer;
      // Pacing: acknowledge every byte as it arrives (batched to ~20 ms or 16 KB), so the
      // server keeps about one round trip of bulk in flight. Not part of the frame queue.
      receivedBytes += data.byteLength;
      if (receivedBytes - ackedBytes >= 16 * 1024) sendGot();
      else if (!gotTimer) gotTimer = window.setTimeout(sendGot, 20);
      const b = new Uint8Array(data);
      if (b[0] === FRAME_PART) {
        // A piece of a large frame: reassemble, then handle the whole frame in order.
        const seq = b[1] | (b[2] << 8) | (b[3] << 16) | (b[4] << 24);
        const dv = new DataView(data, 5, 8);
        const off = dv.getUint32(0, true);
        const total = dv.getUint32(4, true);
        let p = parts.get(seq);
        if (!p) parts.set(seq, (p = { buf: new Uint8Array(total), got: 0 }));
        p.buf.set(b.subarray(13), off);
        p.got += b.length - 13;
        if (p.got < total) return;
        parts.delete(seq);
        const whole = p.buf.buffer as ArrayBuffer;
        if (p.buf[0] === KF) newKf(seq);
        chain = chain.then(() => onFrame(whole, arrived)).catch(() => {});
        return;
      }
      if (b[0] === MEDIA) return onMedia(data);
      // Assets (and MISSING) never wait behind a frame held for its closure.
      if (b[0] === ASSET) {
        const n = b[5] | (b[6] << 8) | (b[7] << 16) | (b[8] << 24);
        const hash = (JSON.parse(new TextDecoder().decode(b.subarray(9, 9 + n))) as { hash: string }).hash;
        arriving.set(hash, (arriving.get(hash) ?? 0) + 1);
        const done = (): void => {
          const left = (arriving.get(hash) ?? 1) - 1;
          if (left > 0) arriving.set(hash, left);
          else arriving.delete(hash);
        };
        assetChain = assetChain.then(() => onFrame(data, arrived)).then(done, done);
      } else if (b[0] === MISSING) assetChain = assetChain.then(() => onFrame(data, arrived)).catch(() => {});
      else {
        if (b[0] === KF) newKf(b[1] | (b[2] << 8) | (b[3] << 16) | (b[4] << 24));
        chain = chain.then(() => onFrame(data, arrived)).catch(() => {});
      }
    };
    s.onclose = () => {
      connected = false;
      hasControl = false;
      // Seqs belong to a connection: what happened to unacked input is unknown, the resumed
      // state is the truth.
      const touched = ops.map((o) => `${o.k}:${o.id}`);
      ops = [];
      ackNext = null;
      reconcile(touched);
      release();
      if (!destroyed && !ended) setTimeout(connect, Math.min(5000, 250 * 2 ** retry++));
    };
  };
  connect();
  pinger = window.setInterval(() => send(enc(PING, { clientTime: wallNow() })), 2000);

  // Mount once the first state (or the end) arrived, so the iframe gets the right viewport.
  await Promise.race([gotState, new Promise((ok) => setTimeout(ok, 5000))]);
  // Not shown before the stylesheet gate has looked at the first state.
  const shown = mountEl.style.visibility;
  mountEl.style.visibility = "hidden";
  const base = await mountPlayer(mountEl, { ...opts, src: doc, localPointer: true, tracker: assets }, decoded);
  player = base;
  const renderer = base.renderer;
  renderer.held = held;
  // The player made a file's media module if the joined state has media: live plays them as
  // real-time tracks instead.
  renderer.media?.destroy();
  renderer.media = null;
  if (mediaTrack.length || doc.events.some(needsMedia)) startMedia();
  if (doc.events.length) await base.seek(head());
  styleGate();
  askWant();
  mountEl.style.visibility = shown;

  // Takeover. The replica takes the viewer's real pointer, so the OS cursor (with the shape the
  // page's CSS gives it), `:hover`/`:active` and the selection highlight are native and local.
  // They change no page state. Everything that does (clicks, keys, wheel) is cancelled in the
  // replica and sent to the page, which is the truth. Pointer moves and wheel deltas are
  // coalesced to one per animation frame; presses, keys and text are never dropped or reordered
  // (pending moves and wheel deltas are flushed before them). Keys go through an offscreen
  // textarea so IME composition and paste work like in a real page.
  const mods = (e: MouseEvent | KeyboardEvent): number => (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);
  const buttons = ["left", "middle", "right"];
  let inputSeq = 0;
  let editSeq = 0;
  /** The key now down whose native edit is on its way (already sent as a key): the character it
   *  types, or `Backspace` / `Delete`. */
  let typed = "";
  const sentAt = new Map<number, number>();
  sentAtRef.m = sentAt;
  const sendInput = (input: LiveInput | LiveInput[]): boolean => {
    if (!hasControl) return false;
    const s = ++inputSeq;
    sentAt.set(s, wallNow());
    if (sentAt.size > 256) sentAt.delete(s - 256);
    send(enc(INPUT, { s, in: Array.isArray(input) ? input : [input] }));
    return true;
  };
  // Keys whose keyDown carries text (Enter submits forms only with "\r").
  const KEY_TEXT: Record<string, string> = { Enter: "\r", Tab: "" };
  const SHORTCUTS: Record<string, string> = { a: "selectAll", c: "copy", x: "cut", z: "undo", y: "redo" };
  const listeners: Array<[EventTarget, string, EventListener]> = [];
  const on = <E extends Event>(t: EventTarget, type: string, fn: (e: E) => void, opt?: AddEventListenerOptions): void => {
    listeners.push([t, type, fn as EventListener]);
    t.addEventListener(type, fn as EventListener, opt);
  };
  const sizeToViewer = (): void => {
    if (!hasControl) return;
    const r = mountEl.getBoundingClientRect();
    if (r.width > 0 && r.height > 0) send(enc(VIEWPORT, { w: r.width, h: r.height }));
  };
  let resizeTimer = 0;
  let resizeObs: ResizeObserver | null = null;
  let swapObs: MutationObserver | null = null;
  let bindReplica = (): void => {};
  let unbindReplica = (): void => {};
  if (opts.captureInput !== false) {
    const kb = document.createElement("textarea");
    kb.setAttribute("aria-label", "Keyboard input for the remote page");
    kb.setAttribute("autocapitalize", "off");
    kb.setAttribute("autocomplete", "off");
    kb.spellcheck = false;
    Object.assign(kb.style, { position: "absolute", left: "0", top: "0", width: "1px", height: "1px", opacity: "0", border: "0", padding: "0", resize: "none", pointerEvents: "none" });
    mountEl.appendChild(kb);
    keyboard = kb;
    // Focus given to the player (after the address bar or a toolbar button) is the page's: keys
    // go to the remote page, as a browser's do after Enter in its address bar.
    mountEl.addEventListener("focus", () => kb.focus({ preventScroll: true }));

    // Replica events are in the replica's CSS px, which are the page's (same viewport).
    let move: { x: number; y: number; buttons: number; mods: number } | null = null;
    let wheel: { x: number; y: number; dx: number; dy: number; mods: number } | null = null;
    // Native scrolls without a wheel: the latest offset per scroller.
    const scrolled = new Map<number, [number, number]>();
    let raf = 0;
    let timer = 0;
    const flush = (): void => {
      if (raf) cancelAnimationFrame(raf);
      clearTimeout(timer);
      raf = 0;
      timer = 0;
      const batch: LiveInput[] = [];
      if (move) batch.push({ k: "mouse", t: "mouseMoved", x: move.x, y: move.y, button: move.buttons & 1 ? "left" : "none", buttons: move.buttons, mods: move.mods });
      if (wheel) batch.push({ k: "wheel", x: wheel.x, y: wheel.y, dx: wheel.dx, dy: wheel.dy, mods: wheel.mods });
      for (const [id, [x, y]] of scrolled) batch.push({ k: "scroll", id, x, y });
      move = null;
      wheel = null;
      scrolled.clear();
      if (batch.length && sendInput(batch)) for (const o of ops) if (o.s === UNSENT) o.s = inputSeq;
    };
    // One send per animation frame; the timer covers a tab whose frames are throttled, so input
    // never waits on rendering.
    const later = (): void => {
      if (!raf) raf = requestAnimationFrame(flush);
      if (!timer) timer = window.setTimeout(flush, 20);
    };
    const now = (input: LiveInput): void => {
      flush();
      sendInput(input);
    };
    const picker = (t: EventTarget | null): t is HTMLSelectElement => {
      const el = t as HTMLSelectElement | null;
      return !!el && el.nodeType === 1 && el.tagName === "SELECT" && !el.multiple && el.size <= 1 && !el.disabled;
    };
    // Inputs whose picker is browser UI (a colour or calendar popup): drawn here, by the
    // replica's own input; the value chosen goes to the page as input (`value`).
    const chooser = (t: EventTarget | null): t is HTMLInputElement => {
      const el = t as HTMLInputElement | null;
      return !!el && el.nodeType === 1 && el.tagName === "INPUT" && /^(color|date|time|datetime-local|month|week)$/.test(el.type) && !el.disabled && !el.readOnly;
    };
    const editable = (t: EventTarget | null): boolean => {
      const el = t as HTMLElement | null;
      if (!el || el.nodeType !== 1) return false;
      return el.isContentEditable || /^(INPUT|TEXTAREA|SELECT|OPTION)$/.test(el.tagName);
    };
    let down = false;
    // The local pointer, in replica coordinates (null: outside it).
    let pt: { x: number; y: number; down: boolean } | null = null;
    // The viewer's pointer state in the replica (hover, :active): the transitions it starts run.
    const local = (el: Node | null, down: boolean): void => player?.renderer.pointer(el, down);
    // The page changed under a still pointer: what is under it now is hovered, as in a browser,
    // down through shadow roots and frames (a frame's element is never the one hovered: what
    // is under the pointer in its document is, as the pointer's own events say).
    const hoverAt = (): void => {
      const rd = shownDoc();
      if (!pt || !rd) return;
      let [x, y] = [pt.x, pt.y];
      let el = rd.elementFromPoint?.(x, y) ?? null;
      for (let inner: Element | null | undefined; el; el = inner) {
        const d = /^i?frame$/i.test(el.tagName) ? (el as HTMLIFrameElement).contentDocument : null;
        if (d) {
          const b = el.getBoundingClientRect();
          const cs = getComputedStyle(el);
          x -= b.left + el.clientLeft + parseFloat(cs.paddingLeft);
          y -= b.top + el.clientTop + parseFloat(cs.paddingTop);
          inner = d.elementFromPoint?.(x, y);
        } else inner = el.shadowRoot?.elementFromPoint(x, y);
        if (!inner || inner === el) break;
      }
      local(el, pt.down);
    };
    // A press says what it was aimed at: the node under the pointer and where in its box, so
    // the page can be hit there even if its layout differs from the replica's (it is loading).
    const press = (t: "mousePressed" | "mouseReleased", e: MouseEvent, [x, y] = [e.clientX, e.clientY]): void => {
      let el: Element | null = origin(e);
      let id: number | null = null;
      while (el && (id = rid(el)) === null) el = el.parentElement ?? ((el.getRootNode() as ShadowRoot).host || null);
      const b = el?.getBoundingClientRect();
      const at = b && b.width > 0 && b.height > 0 && id !== null ? { id, fx: (e.clientX - b.left) / b.width, fy: (e.clientY - b.top) / b.height } : {};
      now({ k: "mouse", t, x, y, button: buttons[e.button] || "left", buttons: t === "mouseReleased" ? e.buttons & ~([1, 4, 2][e.button] ?? 0) : e.buttons, clicks: e.detail || 1, mods: mods(e), ...at });
    };
    const key = (t: "keyDown" | "keyUp", keepDefault = false) => (e: KeyboardEvent) => {
      if (!hasControl || e.isComposing || e.keyCode === 229) return;
      const shortcut = (e.metaKey || e.ctrlKey) && !e.altKey ? SHORTCUTS[e.key.toLowerCase()] : undefined;
      // Paste comes from the viewer's clipboard through the `paste` event.
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "v") return;
      if (!keepDefault) e.preventDefault();
      const printable = e.key.length === 1 && !e.ctrlKey && !e.metaKey;
      const text = t === "keyDown" ? (printable ? e.key : KEY_TEXT[e.key]) : undefined;
      now({
        k: "key",
        t: t === "keyUp" ? "keyUp" : text ? "keyDown" : "rawKeyDown",
        key: e.key,
        code: e.code,
        text: text || undefined,
        vk: e.keyCode,
        mods: mods(e),
        location: e.location || undefined,
        commands: t === "keyDown" && shortcut ? [shortcut] : undefined,
      });
    };
    on(kb, "keydown", key("keyDown"));
    on(kb, "keyup", key("keyUp"));
    // Its keys and pastes are cancelled above and below: what is in it was put there otherwise
    // (an input method, the emoji picker, dictation).
    const typedIn = (e: Event): void => {
      if ((e as InputEvent).isComposing) return;
      if (hasControl && kb.value) now({ k: "text", text: kb.value });
      kb.value = "";
    };
    on(kb, "input", typedIn);
    on(kb, "compositionend", typedIn);
    on(kb, "paste", (e: ClipboardEvent) => {
      const text = e.clipboardData?.getData("text/plain");
      e.preventDefault();
      if (text) now({ k: "text", text });
    });
    // A release outside the replica still ends a drag.
    on(window, "mouseup", (e: MouseEvent) => {
      if (!down) return;
      down = false;
      if (hasControl) press("mouseReleased", e as MouseEvent);
    });

    // Input listeners are on every document of the replica: the top one and each frame's (events
    // do not cross into a parent document). A document is replaced on navigation (and
    // `document.open` drops listeners), so its listeners are (re)bound whenever its root element
    // changes.
    const bound = new Map<Document, { root: Element; ac: AbortController }>();
    unbindReplica = (): void => {
      for (const b of bound.values()) b.ac.abort();
      bound.clear();
    };
    bindReplica = (): void => {
      const top = shownDoc();
      if (!top?.documentElement) return;
      // A new shown document: every listener was for the old one (its frames included). The
      // renderer's frames are the newest document's: bound once it is the one shown.
      if (bound.get(top)?.root !== top.documentElement) unbindReplica();
      const renderer = player?.renderer;
      for (const rd of [top, ...(renderer && !swapping() ? renderer.frameDocs() : [])]) {
        const root = rd.documentElement;
        const b = bound.get(rd);
        if (!root || b?.root === root) continue;
        b?.ac.abort();
        const ac = new AbortController();
        bound.set(rd, { root, ac });
        bindDoc(rd, top, ac.signal);
      }
    };
    /** A point in a frame's viewport, in the top document's (the page's) viewport. */
    const toTop = (d: Document, top: Document, x: number, y: number): [number, number] => {
      for (let f; d !== top && (f = d.defaultView?.frameElement as HTMLElement | null); d = f.ownerDocument) {
        const b = f.getBoundingClientRect();
        const cs = getComputedStyle(f);
        x += b.left + f.clientLeft + parseFloat(cs.paddingLeft);
        y += b.top + f.clientTop + parseFloat(cs.paddingTop);
      }
      return [x, y];
    };
    const bindDoc = (rd: Document, top: Document, signal: AbortSignal): void => {
      const w = rd.defaultView ?? rd;
      const r = (type: string, fn: (e: never) => void, passive = true): void => w.addEventListener(type, fn as EventListener, { capture: true, signal, passive });
      const at = (e: MouseEvent): [number, number] => toTop(rd, top, e.clientX, e.clientY);
      // A press on a scrollbar drags the replica's own (its scrolls are sent as offsets). Only on
      // a scrollbar that is there: the target is a scroll container with a client box (an inline
      // box has none, and its offsetX/Y are not in its own box), its gutter is not empty, and
      // the press is in that strip, measured from its border box on screen (scaled back to
      // its own px). Every other press is the page's (an inline link, overflowing text, a
      // stretched link's ::after, a scaled element's edge).
      const onBar = (e: MouseEvent): boolean => {
        const t = origin(e) as HTMLElement;
        if (t === rd.documentElement) return e.clientX >= t.clientWidth || e.clientY >= t.clientHeight;
        const cs = rd.defaultView?.getComputedStyle(t);
        if (!cs || !(t.clientWidth > 0 && t.clientHeight > 0) || (/^(visible|clip)$/.test(cs.overflowX) && /^(visible|clip)$/.test(cs.overflowY))) return false;
        const b = t.getBoundingClientRect();
        const [bl, bt] = [parseFloat(cs.borderLeftWidth), parseFloat(cs.borderTopWidth)];
        // The gutters: what of the border box is neither border nor client box. A vertical bar
        // on the left (rtl) widens clientLeft past the left border.
        const v = t.offsetWidth - t.clientWidth - bl - parseFloat(cs.borderRightWidth);
        const h = t.offsetHeight - t.clientHeight - bt - parseFloat(cs.borderBottomWidth);
        const x = ((e.clientX - b.left) * t.offsetWidth) / b.width - t.clientLeft;
        const y = ((e.clientY - b.top) * t.offsetHeight) / b.height - bt;
        // (The corner between two bars counts as the vertical bar's.)
        const inY = y >= 0 && y < t.clientHeight + Math.max(h, 0);
        const inX = x >= 0 && x < t.clientWidth;
        return (v > 0 && inY && (t.clientLeft > bl ? x >= bl - t.clientLeft && x < 0 : x >= t.clientWidth && x < t.clientWidth + v)) || (h > 0 && inX && y >= t.clientHeight && y < t.clientHeight + h);
      };
      // Hover and :active are where the viewer's pointer is: local state, at once.
      r("mousemove", (e: MouseEvent) => {
        const [x, y] = at(e);
        pt = { x, y, down: e.buttons > 0 };
        local(origin(e), pt.down);
        if (!hasControl) return;
        move = { x, y, buttons: e.buttons, mods: mods(e) };
        later();
      });
      r(
        "mousedown",
        (e: MouseEvent) => {
          const [x, y] = at(e);
          pt = { x, y, down: true };
          local(origin(e), true);
          if (!hasControl || onBar(e)) return;
          // A <select>'s (or a colour or date input's) picker is browser UI, never in the
          // page's DOM: the replica's own element opens the viewer's native picker, and the
          // choice goes to the page. The press goes to the page too, at once with its release
          // (the viewer's picker may swallow the release): focus follows it as in a browser,
          // so the keyboard reaches that element. The page's own picker is closed (server).
          if (picker(origin(e)) || chooser(origin(e))) {
            press("mousePressed", e, [x, y]);
            press("mouseReleased", e, [x, y]);
            return;
          }
          down = true;
          // Native selection and :active stay local. Editing focus only where typing is
          // predicted (text inputs, textareas); other widgets are the page's alone.
          if (editable(origin(e)) && !predictable(origin(e))) e.preventDefault();
          press("mousePressed", e, [x, y]);
        },
        false,
      );
      r(
        "mouseup",
        (e: MouseEvent) => {
          const [x, y] = at(e);
          pt = { x, y, down: false };
          local(origin(e), false);
          if (!hasControl || !down) return;
          down = false;
          press("mouseReleased", e, [x, y]);
          if (!predictable(deepActive(rd))) kb.focus({ preventScroll: true });
        },
        false,
      );
      r("change", (e: Event) => {
        const el = origin(e);
        if (hasControl && chooser(el)) {
          const id = rid(el);
          if (id !== null) now({ k: "value", id, v: el.value });
          return;
        }
        if (!hasControl || !picker(el)) return;
        const id = rid(el);
        const o = el.options[el.selectedIndex];
        if (id === null || !o) return;
        flush();
        const op: ChoiceOp = { k: "choice", s: UNSENT, id, i: el.selectedIndex };
        ops.push(op);
        if (sendInput({ k: "choice", id, i: op.i, v: o.value, label: o.text })) op.s = inputSeq;
        else ops.splice(ops.indexOf(op), 1);
        reconcile();
      });
      r("mouseout", (e: MouseEvent) => {
        if (e.relatedTarget) return;
        pt = null;
        local(null, false);
      });
      // Default actions that would change the replica's state: the page decides those.
      for (const t of ["click", "auxclick", "dblclick", "contextmenu", "dragstart", "submit"])
        r(t, (e: Event) => hasControl && e.preventDefault(), false);
      // Text dropped on a predicted field is inserted natively, an edit like any other; on other
      // editable content the page inserts it, where a press puts the caret.
      r(
        "drop",
        (e: DragEvent) => {
          if (!hasControl) return;
          const t = origin(e) as HTMLElement;
          const text = e.dataTransfer?.getData("text/plain");
          if (text && predictable(t)) return;
          e.preventDefault();
          if (!text || !t.isContentEditable) return;
          for (const p of ["mousePressed", "mouseReleased"] as const) press(p, e, at(e));
          now({ k: "text", text });
        },
        false,
      );
      r(
        "wheel",
        (e: WheelEvent) => {
          if (!hasControl) return;
          // Pinch zoom (ctrl+wheel) is the page's; scrolling is the replica's own (see `held`).
          if (e.ctrlKey) e.preventDefault();
          const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? rd.documentElement.clientHeight : 1;
          const dx = e.deltaX * unit;
          const dy = e.deltaY * unit;
          const [x, y] = at(e);
          wheel = { x, y, dx: (wheel?.dx ?? 0) + dx, dy: (wheel?.dy ?? 0) + dy, mods: mods(e) };
          later();
          // Hold the scroller the engine picks: the nearest one that can move this way, out
          // through shadow hosts and frames to the top document's.
          if (e.ctrlKey) return;
          const can = (el: Element, root: boolean): boolean => {
            const cs = root ? null : el.ownerDocument.defaultView?.getComputedStyle(el);
            const ok = (o: string | undefined): boolean => root || /(auto|scroll|overlay)/.test(o ?? "");
            const sy = ok(cs?.overflowY) && (dy > 0 ? el.scrollTop < el.scrollHeight - el.clientHeight - 0.5 : dy < 0 && el.scrollTop > 0);
            const sx = ok(cs?.overflowX) && (dx > 0 ? el.scrollLeft < el.scrollWidth - el.clientWidth - 0.5 : dx < 0 && el.scrollLeft > 0);
            return sy || sx;
          };
          let target: Element | null = null;
          let id: number | null = null;
          let el: Element | null = origin(e);
          for (let d: Document | null = rd; d && el; d = el?.ownerDocument ?? null) {
            const root = d.scrollingElement;
            for (; el && el !== root && !target; el = el.parentElement ?? ((el.getRootNode() as ShadowRoot).host || null)) if (can(el, false)) target = el;
            if (target) id = rid(target);
            else if (root && (d === top || can(root, true))) [target, id] = [root, d === top ? 0 : (rid(d) ?? rid(root))];
            if (target) break;
            el = (d.defaultView?.frameElement as Element | null) ?? null;
          }
          if (id === null || !target) return;
          if (!ops.some((o) => o.k === "scroll" && o.id === id && o.s === UNSENT)) {
            ops.push({ k: "scroll", s: UNSENT, id });
            pstats.scrolls.made++;
          }
          held.set(target, id);
          wheeled.add(target);
        },
        false,
      );
      // A held scroller moves natively until the browser says its scroll ended (momentum and
      // smooth scrolling included).
      const scroller = (e: Event): Element => ((e.target as Node).nodeType === 9 ? (e.target as Document).scrollingElement! : (e.target as Element));
      // (A browser without `scrollend` releases at the ack.)
      // A scroller that moved natively without a wheel (a scrollbar drag, autoscroll) sends its
      // offset, held like a wheel's scroll. (Offsets the replica set itself are the page's.)
      r("scroll", (e: Event) => {
        const el = scroller(e);
        if (held.has(el) && "onscrollend" in w) moving.add(el);
        if (!hasControl || wheeled.has(el)) return;
        const id = el === top.scrollingElement ? 0 : el === rd.scrollingElement ? (rid(rd) ?? rid(el)) : rid(el);
        const at: [number, number] = [el.scrollLeft, el.scrollTop];
        const r = id === null ? undefined : remoteScroll.get(id);
        if (id === null || (!held.has(el) && r && Math.round(r[0]) === Math.round(at[0]) && Math.round(r[1]) === Math.round(at[1]))) return;
        scrolled.set(id, at);
        if (!ops.some((o) => o.k === "scroll" && o.id === id && o.s === UNSENT)) ops.push({ k: "scroll", s: UNSENT, id });
        held.set(el, id);
        later();
      });
      r("scrollend", (e: Event) => {
        moving.delete(scroller(e));
        release();
      });
      // Typing into a focused text input or textarea is predicted: the replica's own editing
      // runs natively (caret, selection, IME) and becomes an op tagged with the input's seq.
      /** A field before an edit: its value and selection (null: a type that has none). */
      type Field = { v: string; a: number | null; b: number | null };
      const field = (el: HTMLInputElement | HTMLTextAreaElement): Field => ({ v: el.value, a: el.selectionStart, b: el.selectionEnd });
      const before = new Map<Element, Field>();
      /** What an edit did: `ins` replaced what is between the first `p` and the last `q`
       *  characters. The caret is after it (in `aa`, only that says which `a` is new). */
      const splice = (from: string, to: string, caret: number | null): { p: number; q: number; ins: string } => {
        let q = to.length - (caret ?? to.length);
        if (!from.endsWith(to.slice(to.length - q))) for (q = 0; q < from.length && q < to.length && from.at(-1 - q) === to.at(-1 - q); ) q++;
        let p = 0;
        while (p < from.length - q && p < to.length - q && from[p] === to[p]) p++;
        return { p, q, ins: to.slice(p, to.length - q) };
      };
      const record = (el: HTMLInputElement | HTMLTextAreaElement, s: number, from: string, word = false): void => {
        const id = rid(el);
        const to = el.value;
        if (id === null || from === to) return;
        const { p, q, ins } = splice(from, to, el.selectionEnd);
        ops.push({ k: "edit", s, id, tail: q, del: from.length - p - q, ins, base: remoteVal.get(id) ?? from, pv: to, word });
        pstats.edits.made++;
        reconcile();
      };
      /** An edit no key made (emoji picker, input method, suggestion, paste, drop, autofill): the
       *  page gets it as the text that changed. Text put in at the caret goes to the page's own;
       *  otherwise it says where it went: the browser may have selected by itself what it replaced
       *  (an accent over its letter), or the field may not be the focused one (`away`). A field
       *  no `beforeinput` announced was set whole. */
      const edit = (el: HTMLInputElement | HTMLTextAreaElement, was?: Field, away = false, word = false): void => {
        const id = rid(el);
        const to = el.value;
        const from = was?.v ?? (id !== null && ops.some((o) => o.k === "edit" && o.id === id) ? predicted.get(`edit:${id}`) : remoteVal.get(id!)) ?? "";
        if (id === null || from === to) return;
        const { p, q } = splice(from, to, el.selectionEnd);
        const [a, b] = was && was.a !== null && was.b !== null ? (was.b === from.length - q && was.a <= p ? [was.a, was.b] : [p, from.length - q]) : [0, from.length];
        const text = to.slice(a, to.length - (from.length - b));
        const own = !away && a === b && a === was?.a && deepActive(rd) === el;
        now(own ? { k: "text", text } : { k: "text", text, id, sel: [a, b] });
        record(el, inputSeq, from, word);
      };
      const PREDICTED_INPUT = /^(insertText|insertReplacementText|insertFromPaste|insertFromDrop|insertCompositionText|deleteContentBackward|deleteContentForward)$/;
      r(
        "beforeinput",
        (e: InputEvent) => {
          if (!hasControl) return;
          const t = origin(e);
          if (!predictable(t) || !PREDICTED_INPUT.test(e.inputType)) return e.preventDefault();
          before.set(t, field(t));
        },
        false,
      );
      r("input", (e: Event) => {
        const t = origin(e);
        if (!hasControl || !predictable(t) || (e as InputEvent).isComposing || composingId !== null) return;
        const was = before.get(t);
        before.delete(t);
        const { inputType, data } = e as InputEvent;
        const keyed = typed && (typed.length > 1 ? /^delete/.test(inputType) : data === typed);
        typed = "";
        if (keyed && was) return record(t, editSeq, was.v);
        const drop = inputType === "insertFromDrop";
        edit(t, was, drop);
        // (What was dropped is selected: the caret goes after it, as on the page.)
        if (drop && t.selectionEnd !== null) t.setSelectionRange(t.selectionEnd, t.selectionEnd);
      });
      let composed: Field | undefined;
      r("compositionstart", (e: CompositionEvent) => {
        const t = origin(e);
        if (!hasControl || !predictable(t)) return;
        composingId = rid(t);
        composed = field(t);
      });
      r("compositionend", (e: CompositionEvent) => {
        const t = origin(e);
        if (!hasControl || !predictable(t)) return;
        composingId = null;
        before.delete(t);
        edit(t, composed, false, true);
      });
      r(
        "keydown",
        (e: KeyboardEvent) => {
          typed = "";
          const t = origin(e);
          if (!predictable(t) || !hasControl || e.isComposing || e.keyCode === 229) return key("keyDown")(e);
          const k = e.key.toLowerCase();
          const cmd = e.metaKey || e.ctrlKey;
          // Text, deletion and caret movement run natively (predicted / local); the rest is
          // the page's (Enter, Tab, cut, undo...).
          const native = cmd ? k === "a" || k === "c" : e.key.length === 1 || /^(Backspace|Delete|Arrow\w+|Home|End|PageUp|PageDown)$/.test(e.key);
          if (cmd && k === "v") return; // sent as the edit it makes
          key("keyDown", native)(e);
          editSeq = inputSeq;
          if (!cmd && !/^(Arrow|Home|End|Page)/.test(e.key)) typed = e.key;
        },
        false,
      );
      r("keyup", (e: KeyboardEvent) => {
        typed = "";
        key("keyUp")(e);
      }, false);
    };
    // Size the remote viewport to this viewer while it holds control.
    if (typeof ResizeObserver !== "undefined") {
      resizeObs = new ResizeObserver(() => {
        const r = mountEl.getBoundingClientRect();
        if (hasControl && r.width > 0 && r.height > 0) player?.renderer.viewTo(r.width, r.height);
        clearTimeout(resizeTimer);
        resizeTimer = window.setTimeout(sizeToViewer, 200);
      });
      resizeObs.observe(mountEl);
    }
    controlFns.add(({ you }) => {
      if (you) sizeToViewer();
    });
    // The shown document changes when the next one's gate opens (its fonts may load later than
    // any frame): the input follows it.
    swapObs = new MutationObserver(() => {
      bindReplica();
      hoverAt();
    });
    swapObs.observe(mountEl, { childList: true, subtree: true });
    bindReplica();
    afterApply = () => {
      bindReplica();
      hoverAt();
    };
  }

  // A navigation is a prediction like typing: the address bar shows it at once and adopts
  // the page's URL only when the new document arrives (or the navigation fails or stops).
  const nav = (op: string, url?: string): boolean => {
    if (!hasControl) return false;
    const s = ++inputSeq;
    send(enc(NAV, { op, url, s }));
    navError = null;
    if (op === "stop") pendingNav = null;
    else {
      const shown = op === "navigate" && url ? (/^[a-z][a-z0-9+.-]*:/i.test(url) ? url : `https://${url}`) : null;
      pendingNav = { s, url: shown, at: wallNow(), to: null, commits: [] };
    }
    return true;
  };

  const goLive = (): void => {
    live = true;
    base.pause();
    void base.seek(head());
  };
  const lp: LivePlayer = {
    ...base,
    seek: (ms: number) => {
      live = ms >= head();
      return base.seek(ms);
    },
    play: () => {
      if (!live) base.play();
    },
    pause: () => {
      live = false;
      base.pause();
    },
    trace: () => ({ inputs: [...trace.inputs], frames: [...trace.frames], assets: [...trace.assets] }),
    predictionStats: () => JSON.parse(JSON.stringify(pstats)),
    liveStats: (): LiveStats => {
      const now = wallNow();
      while (traffic.length && now - traffic[0][0] > 5000) traffic.shift();
      const span = traffic.length ? Math.max(1000, now - traffic[0][0]) / 1000 : 1;
      const first = doc.events.find((e) => e[1] === "kf");
      return {
        latencyMs: { p50: percentile(latencies, 0.5), p95: percentile(latencies, 0.95), n: latencies.length },
        bytesPerSec: traffic.reduce((a, x) => a + x[1], 0) / span,
        eventsPerSec: traffic.reduce((a, x) => a + x[2], 0) / span,
        buffered: { fromMs: first ? first[0] : 0, toMs: head(), events: doc.events.length },
        rttMs: rtt,
        clockOffsetMs: offset,
        t0Ms: t0,
        media: player?.renderer.media?.stats?.() ?? null,
        lastSeq,
        live,
        connected,
        ended,
      };
    },
    isLive: () => live,
    goLive,
    // The <domcast-player> bar shows this next to the speed button: rejoin the head.
    control: () => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "live";
      b.textContent = "● Live";
      b.onclick = goLive;
      const show = (): void => {
        b.setAttribute("aria-pressed", String(live));
        b.style.color = live ? "#f87171" : "";
      };
      show();
      base.on("time", show);
      return b;
    },
    lastSeq: () => lastSeq,
    ended: () => ended,
    canControl: () => canControl,
    hasControl: () => hasControl,
    requestControl: () => {
      wantControl = true;
      send(enc(CONTROL_REQUEST, {}));
    },
    releaseControl: () => {
      wantControl = false;
      send(enc(CONTROL_RELEASE, {}));
    },
    sendInput,
    navigate: (url: string) => nav("navigate", url),
    back: () => nav("back"),
    forward: () => nav("forward"),
    reload: () => nav("reload"),
    setViewport: (w: number, h: number) => hasControl && (send(enc(VIEWPORT, { w, h })), true),
    url: () => {
      // A navigation that never produces a document (e.g. a download) stops showing after 60 s.
      if (pendingNav && wallNow() - pendingNav.at > 60_000) pendingNav = null;
      return pendingNav?.url ?? pageUrl;
    },
    // Until the new document replaces the old one on screen, as a browser's spinner.
    loading: () => !!pendingNav || swapping(),
    debugNav: () => ({ pendingNav, epoch }),
    debugAssets: () => ({ missing: assets.missing().map((h) => `${h}:${assetUrls.has(h) ? "have" : "no"}:${assets.isWaited(h) ? "waited" : "unwaited"}`), pendingTexts: assets.pendingTexts(), have: assetUrls.size, gated: gated(), arrivedLog: arrivedLog.slice(-12) }),
    stop: () => nav("stop"),
    navError: () => navError,
    onControl: (fn) => {
      controlFns.add(fn);
      return () => controlFns.delete(fn);
    },
    destroy: () => {
      destroyed = true;
      clearInterval(pinger);
      for (const [t, type, fn] of listeners) t.removeEventListener(type, fn);
      unbindReplica();
      resizeObs?.disconnect();
      swapObs?.disconnect();
      clearTimeout(resizeTimer);
      ws?.close();
      base.destroy();
    },
  };
  // Playing back from history reaches the head: follow it again.
  base.on("time", ({ ms }) => {
    bindReplica();
    if (!live && ms >= head() && head() > 0) live = true;
  });
  return lp;
}

(globalThis as { __domcastLive?: unknown }).__domcastLive = createLivePlayer;

export { createPlayer };
