import { createPlayer, mountPlayer } from "./player";
import type { DcastDocument, DcastEvent, DecodedDcast, DomcastPlayer, PlayerOptions } from "./types";

// Frame types (crates/domcast-stream/src/frame.rs).
const HELLO = 0x01;
const KF = 0x02;
const EVENTS = 0x03;
const ASSET = 0x04;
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

/** One input for the recorded page, in its CSS pixels (see `domcast_stream::Input`). */
export type LiveInput =
  | { k: "mouse"; t: "mousePressed" | "mouseReleased" | "mouseMoved"; x: number; y: number; button?: string; buttons?: number; clicks?: number; mods?: number }
  | { k: "wheel"; x: number; y: number; dx: number; dy: number; mods?: number }
  | { k: "key"; t: "keyDown" | "keyUp" | "rawKeyDown" | "char"; key?: string; code?: string; text?: string; vk?: number; mods?: number; location?: number; commands?: string[] }
  | { k: "text"; text: string };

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
  lastSeq: number;
  live: boolean;
  connected: boolean;
  ended: boolean;
}

export interface LivePlayer extends DomcastPlayer {
  liveStats(): LiveStats;
  isLive(): boolean;
  /** Jump to the newest state and follow it. */
  goLive(): void;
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
  /** URL of the page shown at the head. */
  url(): string;
}

const wallNow = (): number => performance.timeOrigin + performance.now();

const enc = (type: number, json: unknown): Uint8Array => {
  const body = new TextEncoder().encode(JSON.stringify(json));
  const out = new Uint8Array(5 + body.length);
  out[0] = type;
  out.set(body, 5);
  return out;
};

async function jsonOf(p: Uint8Array): Promise<string> {
  if (p[0] !== 0x1f || p[1] !== 0x8b) return new TextDecoder().decode(p);
  const s = new Blob([p as BlobPart]).stream().pipeThrough(new DecompressionStream("gzip"));
  return new Response(s).text();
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
  const decoded: DecodedDcast = {
    doc,
    flags: 0,
    assetUrls,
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
  let retry = 0;
  const latencies: number[] = [];
  const traffic: Array<[number, number, number]> = []; // [wall ms, bytes, events]
  const partial = new Map<string, { mime: string; buf: Uint8Array; got: number }>();
  const controlFns = new Set<(s: { holder: number | null; you: boolean }) => void>();
  let chain: Promise<void> = Promise.resolve();
  let player: (DomcastPlayer & { refresh(): void }) | null = null;
  let firstState: () => void = () => {};
  const gotState = new Promise<void>((ok) => (firstState = ok));

  const send = (b: Uint8Array): void => {
    if (ws && ws.readyState === 1) ws.send(b);
  };
  const head = (): number => (doc.events.length ? doc.events[doc.events.length - 1][0] : 0);

  const addAsset = (hash: string, blob: Blob): void => {
    if (!assetUrls.has(hash)) assetUrls.set(hash, URL.createObjectURL(blob));
  };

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
          if (v) addAsset(h, v);
        }),
    );
  };

  const append = (evs: DcastEvent[], seq: number, bytes: number, measure: boolean): void => {
    const now = wallNow();
    for (const e of evs) {
      if (e[1] === "kf") {
        doc.meta.viewport = { ...e[2].frame.vp };
        pageUrl = e[2].frame.url;
      } else if (e[1] === "nav") pageUrl = e[2].url;
      else if (e[1] === "vp") doc.meta.viewport = { w: e[2].w, h: e[2].h, dpr: e[2].dpr };
      doc.events.push(e);
      if (measure && t0 !== null) latencies.push(now + offset - (t0 + e[0]));
    }
    if (latencies.length > 2000) latencies.splice(0, latencies.length - 2000);
    traffic.push([now, bytes, evs.length]);
    lastSeq = Math.max(lastSeq, seq);
    doc.meta.durationMs = Math.max(doc.meta.durationMs, head());
    if (!player) return;
    player.refresh();
    if (live) void player.seek(head());
  };

  const onFrame = async (data: ArrayBuffer): Promise<void> => {
    const b = new Uint8Array(data);
    if (b.length < 5) return;
    const type = b[0];
    const seq = b[1] | (b[2] << 8) | (b[3] << 16) | (b[4] << 24);
    const p = b.subarray(5);
    traffic.push([wallNow(), b.length, 0]);
    if (type === ASSET) {
      const n = p[0] | (p[1] << 8) | (p[2] << 16) | (p[3] << 24);
      const h = JSON.parse(new TextDecoder().decode(p.subarray(4, 4 + n))) as { hash: string; mime: string; off: number; total: number };
      const data = p.subarray(4 + n);
      let a = partial.get(h.hash);
      if (!a) partial.set(h.hash, (a = { mime: h.mime, buf: new Uint8Array(h.total), got: 0 }));
      a.buf.set(data, h.off);
      a.got += data.length;
      if (a.got >= h.total) {
        partial.delete(h.hash);
        const blob = new Blob([a.buf as BlobPart], { type: a.mime });
        addAsset(h.hash, blob);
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
        if (t0 === null && type === KF) t0 = wallNow() + offset - evs[0][0];
        append(evs, seq, b.length, type === EVENTS && seq > joinSeq);
        if (type === KF) firstState();
        break;
      }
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
        player?.refresh();
        firstState();
        break;
      case CONTROL_GRANT:
        hasControl = !!v.you;
        for (const fn of controlFns) fn({ holder: v.holder ?? null, you: hasControl });
        break;
    }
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
      const have = [...new Set([...cached, ...assetUrls.keys()])].slice(-4096);
      s.send(enc(RESUME, { lastSeq: lastSeq >= 0 ? lastSeq : null, have }));
      send(enc(PING, { clientTime: wallNow() }));
    };
    s.onmessage = (m) => {
      chain = chain.then(() => onFrame(m.data as ArrayBuffer)).catch(() => {});
    };
    s.onclose = () => {
      connected = false;
      hasControl = false;
      if (!destroyed && !ended) setTimeout(connect, Math.min(5000, 250 * 2 ** retry++));
    };
  };
  connect();
  pinger = window.setInterval(() => send(enc(PING, { clientTime: wallNow() })), 2000);

  // Mount once the first state (or the end) arrived, so the iframe gets the right viewport.
  await Promise.race([gotState, new Promise((ok) => setTimeout(ok, 5000))]);
  const base = await mountPlayer(mountEl, { ...opts, src: doc }, decoded);
  player = base;
  if (doc.events.length) await base.seek(head());

  // Takeover: forward input from the stage while this viewer holds control. Pointer positions
  // are scaled from the displayed iframe to the page's viewport. Keys go through an offscreen
  // textarea so IME composition and paste work like in a real page.
  const toPage = (e: MouseEvent): { x: number; y: number } => {
    const r = mountEl.querySelector("iframe")!.getBoundingClientRect();
    const vp = doc.meta.viewport;
    return { x: ((e.clientX - r.left) * vp.w) / r.width, y: ((e.clientY - r.top) * vp.h) / r.height };
  };
  const mods = (e: MouseEvent | KeyboardEvent): number => (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);
  const buttons = ["left", "middle", "right"];
  const sendInput = (input: LiveInput | LiveInput[]): boolean => {
    if (!hasControl) return false;
    send(enc(INPUT, Array.isArray(input) ? input : [input]));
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
  if (opts.captureInput !== false) {
    const kb = document.createElement("textarea");
    kb.setAttribute("aria-label", "Keyboard input for the remote page");
    kb.setAttribute("autocapitalize", "off");
    kb.setAttribute("autocomplete", "off");
    kb.spellcheck = false;
    Object.assign(kb.style, { position: "absolute", left: "0", top: "0", width: "1px", height: "1px", opacity: "0", border: "0", padding: "0", resize: "none", pointerEvents: "none" });
    mountEl.appendChild(kb);
    let pendingMove: MouseEvent | null = null;
    const move = (e: MouseEvent): void => {
      if (!hasControl) return;
      if (!pendingMove) {
        requestAnimationFrame(() => {
          const m = pendingMove;
          pendingMove = null;
          if (m) sendInput({ k: "mouse", t: "mouseMoved", ...toPage(m), button: m.buttons & 1 ? "left" : "none", buttons: m.buttons, mods: mods(m) });
        });
      }
      pendingMove = e;
    };
    let down = false;
    const press = (t: "mousePressed" | "mouseReleased", e: MouseEvent): void => {
      e.preventDefault();
      sendInput({ k: "mouse", t, ...toPage(e), button: buttons[e.button] || "left", buttons: e.buttons, clicks: e.detail || 1, mods: mods(e) });
    };
    on(mountEl, "mousedown", (e: MouseEvent) => {
      if (!hasControl) return;
      down = true;
      kb.focus({ preventScroll: true });
      press("mousePressed", e);
    });
    // Releases outside the stage still end a drag-select.
    on(window, "mouseup", (e: MouseEvent) => {
      if (!down) return;
      down = false;
      if (hasControl) press("mouseReleased", e);
    });
    on(mountEl, "mousemove", move);
    on(mountEl, "contextmenu", (e: Event) => hasControl && e.preventDefault());
    on(
      mountEl,
      "wheel",
      (e: WheelEvent) => {
        if (!hasControl) return;
        e.preventDefault();
        const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? mountEl.clientHeight : 1;
        sendInput({ k: "wheel", ...toPage(e), dx: e.deltaX * unit, dy: e.deltaY * unit, mods: mods(e) });
      },
      { passive: false },
    );
    const key = (t: "keyDown" | "keyUp") => (e: KeyboardEvent) => {
      if (!hasControl || e.isComposing || e.keyCode === 229) return;
      const shortcut = (e.metaKey || e.ctrlKey) && !e.altKey ? SHORTCUTS[e.key.toLowerCase()] : undefined;
      // Paste comes from the viewer's clipboard through the `paste` event.
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "v") return;
      e.preventDefault();
      const printable = e.key.length === 1 && !e.ctrlKey && !e.metaKey;
      const text = t === "keyDown" ? (printable ? e.key : KEY_TEXT[e.key]) : undefined;
      sendInput({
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
    on(kb, "compositionend", (e: CompositionEvent) => {
      if (e.data) sendInput({ k: "text", text: e.data });
      kb.value = "";
    });
    on(kb, "paste", (e: ClipboardEvent) => {
      const text = e.clipboardData?.getData("text/plain");
      e.preventDefault();
      if (text) sendInput({ k: "text", text });
    });
    // Size the remote viewport to this viewer while it holds control.
    if (typeof ResizeObserver !== "undefined") {
      resizeObs = new ResizeObserver(() => {
        clearTimeout(resizeTimer);
        resizeTimer = window.setTimeout(sizeToViewer, 200);
      });
      resizeObs.observe(mountEl);
    }
    controlFns.add(({ you }) => {
      if (you) sizeToViewer();
    });
  }

  const nav = (op: string, url?: string): boolean => {
    if (!hasControl) return false;
    send(enc(NAV, { op, url }));
    return true;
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
        lastSeq,
        live,
        connected,
        ended,
      };
    },
    isLive: () => live,
    goLive: () => {
      live = true;
      base.pause();
      void base.seek(head());
    },
    lastSeq: () => lastSeq,
    ended: () => ended,
    canControl: () => canControl,
    hasControl: () => hasControl,
    requestControl: () => send(enc(CONTROL_REQUEST, {})),
    releaseControl: () => send(enc(CONTROL_RELEASE, {})),
    sendInput,
    navigate: (url: string) => nav("navigate", url),
    back: () => nav("back"),
    forward: () => nav("forward"),
    reload: () => nav("reload"),
    setViewport: (w: number, h: number) => hasControl && (send(enc(VIEWPORT, { w, h })), true),
    url: () => pageUrl,
    onControl: (fn) => {
      controlFns.add(fn);
      return () => controlFns.delete(fn);
    },
    destroy: () => {
      destroyed = true;
      clearInterval(pinger);
      for (const [t, type, fn] of listeners) t.removeEventListener(type, fn);
      resizeObs?.disconnect();
      clearTimeout(resizeTimer);
      ws?.close();
      base.destroy();
    },
  };
  // Playing back from history reaches the head: follow it again.
  base.on("time", ({ ms }) => {
    if (!live && ms >= head() && head() > 0) live = true;
  });
  return lp;
}

(globalThis as { __domcastLive?: unknown }).__domcastLive = createLivePlayer;

export { createPlayer };
