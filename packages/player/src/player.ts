import { decodeDcast } from "./decode";
import { DcastRenderer } from "./renderer";
import { isForbiddenNode } from "./sanitize";
import type { create as createMedia } from "./media";

// Where this script was loaded from (the IIFE build defines it as document.currentScript.src).
let selfUrl = "";
try {
  selfUrl = import.meta.url;
} catch {
  // no script URL (inline): media.min.js must be preloaded or given as `mediaModule`
}

type MediaGlobal = { domcastMedia?: { create: typeof createMedia }; DOMCAST_MEDIA_URL?: string };

/** `media.min.js` (tiles + synced media): already present, or loaded from `url` / next to this script. */
function loadMedia(url?: string): Promise<MediaGlobal["domcastMedia"]> {
  const g = globalThis as MediaGlobal;
  if (g.domcastMedia) return Promise.resolve(g.domcastMedia);
  return new Promise((resolve) => {
    try {
      const s = document.createElement("script");
      s.src = url || g.DOMCAST_MEDIA_URL || new URL("media.min.js", selfUrl || location.href).href;
      s.onload = s.onerror = () => resolve(g.domcastMedia);
      document.head.appendChild(s);
    } catch {
      resolve(undefined);
    }
  });
}
import type {
  CursorState,
  DcastDocument,
  DecodedDcast,
  DcastEvent,
  DomNode,
  DomcastPlayer,
  FitMode,
  FrameContext,
  LogPayload,
  MarkPayload,
  NavPayload,
  NetPayload,
  PlayerEventMap,
  PlayerMeta,
  PlayerOptions,
  PtrPayload,
  RectResult,
  SearchHit,
} from "./types";

export interface TransformBox {
  scale: number;
  offsetX: number;
  offsetY: number;
}

/** Pure coordinate transform helper for `fit: "contain" | "cover" | "none"`. */
export function computeFitTransform(
  containerW: number,
  containerH: number,
  viewportW: number,
  viewportH: number,
  fit: FitMode,
): TransformBox {
  if (fit === "none" || viewportW <= 0 || viewportH <= 0 || containerW <= 0 || containerH <= 0) {
    return { scale: 1, offsetX: 0, offsetY: 0 };
  }
  const scale =
    fit === "cover"
      ? Math.max(containerW / viewportW, containerH / viewportH)
      : Math.min(containerW / viewportW, containerH / viewportH);
  const offsetX = (containerW - viewportW * scale) / 2;
  const offsetY = (containerH - viewportH * scale) / 2;
  return { scale, offsetX, offsetY };
}

function makeSnippet(text: string, idx: number, queryLen: number): string {
  const cleaned = text.replace(/\s+/g, " ").trim();
  const radius = 36;
  const start = Math.max(0, idx - radius);
  const end = Math.min(cleaned.length, idx + queryLen + radius);
  const prefix = start > 0 ? "…" : "";
  const suffix = end < cleaned.length ? "…" : "";
  return `${prefix}${cleaned.slice(start, end)}${suffix}`;
}

function buildMeta(doc: DcastDocument): PlayerMeta {
  const clicks: PlayerMeta["clicks"] = [];
  const markers: PlayerMeta["markers"] = [];
  for (const [ms, code, payload] of doc.events) {
    if (code === "ptr") {
      const p = payload as PtrPayload;
      if (p.k === "c") {
        clicks.push({
          ms,
          nodeId: p.id,
          selector: p.sel,
          label: p.label,
          x: p.x,
          y: p.y,
        });
      }
    } else if (code === "mark") {
      const m = payload as MarkPayload;
      markers.push({
        ms,
        name: m.name,
        label: m.label,
        targetId: m.id,
        data: m.data,
      });
    }
  }
  if (markers.length === 0 && doc.meta.markers) {
    for (const m of doc.meta.markers) {
      markers.push({
        ms: m.t,
        name: m.name,
        label: m.label,
        targetId: m.targetId,
        data: m.data,
      });
    }
  }
  return {
    durationMs: doc.meta.durationMs,
    viewport: { ...doc.meta.viewport },
    colorScheme: doc.meta.colorScheme || "light",
    title: doc.meta.title || "",
    url: doc.meta.url || "",
    pages: doc.meta.pages ? [...doc.meta.pages] : [],
    clicks,
    markers,
    hasAudio: Boolean(doc.audio && doc.audio.length > 0),
  };
}

function indexSearchableTimeline(
  doc: DcastDocument,
): Array<{ ms: number; nodeId: number; text: string }> {
  const entries: Array<{ ms: number; nodeId: number; text: string }> = [];
  const lastText = new Map<number, string>();
  const skipNodes = new Set<number>();

  const pushText = (ms: number, nodeId: number, text: string) => {
    if (!text) return;
    const prev = lastText.get(nodeId);
    if (prev === text) return;
    lastText.set(nodeId, text);
    entries.push({ ms, nodeId, text });
  };

  const walkNode = (ms: number, node: DomNode, insideSkip: boolean): void => {
    const id = node[0];
    const tag = node[1];
    if (tag === "#d" || tag === "#c") return;
    if (tag === "#t") {
      if (!insideSkip) pushText(ms, id, node[2] as string);
      return;
    }
    if (tag === "#s") {
      const children = node[4] as DomNode[] | undefined;
      if (children) {
        for (const ch of children) walkNode(ms, ch, insideSkip);
      }
      return;
    }
    if (tag === "#f") {
      walkNode(ms, (node[2] as { tree: DomNode }).tree, insideSkip);
      return;
    }
    const skip = insideSkip || tag.toLowerCase() === "style" || isForbiddenNode(node);
    if (skip) skipNodes.add(id);
    const children = node[3] as DomNode[] | undefined;
    if (children) {
      for (const ch of children) walkNode(ms, ch, skip);
    }
  };

  for (const [ms, code, payload] of doc.events) {
    if (code === "kf") {
      lastText.clear();
      skipNodes.clear();
      walkNode(ms, payload.frame.tree, false);
    } else if (code === "mut") {
      if (payload.rem) {
        for (const id of payload.rem) {
          lastText.delete(id);
          skipNodes.delete(id);
        }
      }
      if (payload.add) {
        for (const add of payload.add) {
          walkNode(ms, add.n, skipNodes.has(add.p));
        }
      }
      if (payload.txt) {
        for (const [id, text] of payload.txt) {
          if (!skipNodes.has(id)) pushText(ms, id, text);
        }
      }
    }
  }

  return entries;
}

/**
 * Create a zero-dependency headless `.dcast` player mounted inside `mountEl`.
 * Renders inside `<iframe sandbox="allow-same-origin">` with strict CSP and
 * exposes deterministic seeking, coordinate-scaled spatial queries, CSS/frame
 * hooks, copy mode, timeline search, and typed events.
 */
export async function createPlayer(
  mountEl: HTMLElement,
  opts: PlayerOptions,
): Promise<DomcastPlayer> {
  // Live streams (`ws://`) need `@domcast/player/live`, which registers itself here.
  if (typeof opts.src === "string" && /^wss?:/i.test(opts.src)) {
    const live = (globalThis as { __domcastLive?: typeof createPlayer }).__domcastLive;
    if (!live) throw new Error("ws:// sources need @domcast/player/live");
    return live(mountEl, opts);
  }
  const decoded = await decodeDcast(opts.src, opts.maxJsonBytes);
  return mountPlayer(mountEl, opts, opts.transform ? { ...decoded, doc: opts.transform(decoded.doc) } : decoded);
}

/** What a live stream needs beyond the player API: the renderer (`reindex()` after events
 *  are appended, `gate()`/`gated` for the first-paint gate). */
export interface LiveHooks {
  renderer: DcastRenderer;
}

/** Mounts a player on a decoded recording. A live stream keeps appending to `decoded.doc`
 *  and calls `refresh()` after each append. */
export async function mountPlayer(
  mountEl: HTMLElement,
  opts: PlayerOptions,
  decoded: DecodedDcast,
): Promise<DomcastPlayer & LiveHooks> {
  const { doc, assetUrls } = decoded;

  const fit: FitMode = opts.fit ?? "contain";
  let copyMode = opts.copyMode ?? false;
  const syncAnimations = opts.syncAnimations ?? true;
  const loop = opts.loop ?? false;
  let rate = opts.rate && opts.rate > 0 ? opts.rate : 1;
  let playing = false;
  let destroyed = false;
  let rafId = 0;
  let lastWallMs = 0;
  let currentMs = 0;
  let playUntilTarget: number | null = null;
  /** Ends the pending playUntil(): resolves it, or rejects it with the error that stopped playback. */
  let playUntilResolve: ((e?: unknown) => void) | null = null;

  const dur = (): number =>
    doc.meta.durationMs > 0
      ? doc.meta.durationMs
      : doc.events.length > 0
        ? doc.events[doc.events.length - 1][0]
        : 0;
  const playerMeta = buildMeta(doc);

  // Inner positioning stage so mountEl keeps user layout intact
  const stageEl = document.createElement("div");
  stageEl.setAttribute("data-dc-stage", "");
  stageEl.style.position = "relative";
  stageEl.style.width = "100%";
  stageEl.style.height = "100%";
  stageEl.style.overflow = "hidden";
  mountEl.appendChild(stageEl);

  let transform: TransformBox = { scale: 1, offsetX: 0, offsetY: 0 };

  const listeners = new Map<keyof PlayerEventMap, Set<(p: unknown) => void>>();
  const frameHooks = new Set<(ms: number, ctx: FrameContext) => void>();

  const emit = <K extends keyof PlayerEventMap>(event: K, payload: PlayerEventMap[K]): void => {
    const set = listeners.get(event);
    if (!set) return;
    for (const fn of set) fn(payload);
  };

  const emitState = (): void => {
    emit("state", { playing, ms: currentMs, rate, copyMode });
  };

  const handleTimelineEvent = (ev: DcastEvent): void => {
    const [ms, code, payload] = ev;
    switch (code) {
      case "ptr": {
        const p = payload as PtrPayload;
        if (p.k === "c") {
          emit("click", {
            ms,
            nodeId: p.id,
            selector: p.sel,
            label: p.label,
            x: p.x,
            y: p.y,
            rect: p.id !== undefined ? getRect(p.id) : null,
          });
        }
        break;
      }
      case "nav": {
        const n = payload as NavPayload;
        emit("navigate", { ms, url: n.url, title: n.title, kind: n.kind });
        break;
      }
      case "mark": {
        const m = payload as MarkPayload;
        emit("marker", {
          ms,
          name: m.name,
          label: m.label,
          targetId: m.id,
          selector: m.sel,
          data: m.data,
        });
        break;
      }
      case "log": {
        const l = payload as LogPayload;
        emit("console", { ms, level: l.lvl, text: l.text });
        break;
      }
      case "net": {
        const n = payload as NetPayload;
        emit("network", {
          ms,
          method: n.method,
          url: n.url,
          status: n.status,
          durMs: n.durMs,
          reqBytes: n.reqBytes,
          resBytes: n.resBytes,
        });
        break;
      }
    }
  };

  const updateLayout = (): void => {
    const vp = renderer.getViewport();
    // Fit to the stage's layout size, not its on-screen box: a CSS transform on the stage or an
    // ancestor (a zoom, a scaled slide) already scales the replay, and must not count twice.
    const cw = stageEl.clientWidth || stageEl.getBoundingClientRect().width || vp.w;
    const ch = stageEl.clientHeight || stageEl.getBoundingClientRect().height || vp.h;
    transform = computeFitTransform(cw, ch, vp.w, vp.h, fit);
    renderer.iframe.style.transform =
      `translate(${transform.offsetX}px, ${transform.offsetY}px) scale(${transform.scale})`;
  };

  const renderer = new DcastRenderer(stageEl, {
    doc,
    assetUrls,
    cssTexts: decoded.cssTexts,
    copyMode,
    syncAnimations,
    muted: opts.muted,
    localPointer: opts.localPointer,
    tracker: opts.tracker,
    onViewportChange: () => updateLayout(),
    onEmitEvent: handleTimelineEvent,
    onLink: (href, nodeId, ms) => emit("link", { ms, href, nodeId }),
  });

  // Track responsive container resizes
  let resizeObserver: ResizeObserver | null = null;
  if (typeof ResizeObserver !== "undefined") {
    resizeObserver = new ResizeObserver(() => updateLayout());
    resizeObserver.observe(stageEl);
  }
  updateLayout();

  const resolveElement = (selOrNodeId: string | number): Element | null => {
    if (typeof selOrNodeId === "number") {
      const node = renderer.byId(selOrNodeId);
      if (!node) return null;
      if (node.nodeType === 1) return node as Element;
      if (node.nodeType === 3) return node.parentElement;
      return null;
    }
    return renderer.query(selOrNodeId);
  };

  const getRect = (selOrNodeId: string | number): RectResult | null => {
    const el = resolveElement(selOrNodeId);
    if (!el) return null;
    const r = el.getBoundingClientRect();
    const vp = renderer.getViewport();
    const iframeDoc = renderer.getDoc();
    let visible = r.width > 0 && r.height > 0;
    if (visible && iframeDoc?.defaultView) {
      try {
        const cs = iframeDoc.defaultView.getComputedStyle(el);
        if (cs.display === "none" || cs.visibility === "hidden" || parseFloat(cs.opacity) === 0) {
          visible = false;
        }
      } catch {
        // Ignore computed style errors
      }
    }
    if (visible) {
      visible = r.right > 0 && r.bottom > 0 && r.left < vp.w && r.top < vp.h;
    }
    const { scale, offsetX, offsetY } = transform;
    return {
      x: r.left,
      y: r.top,
      w: r.width,
      h: r.height,
      visible,
      screen: {
        x: offsetX + r.left * scale,
        y: offsetY + r.top * scale,
        w: r.width * scale,
        h: r.height * scale,
      },
    };
  };

  const getCursor = (): CursorState => {
    const c = renderer.getCursor();
    const { scale, offsetX, offsetY } = transform;
    return {
      ...c,
      screen: {
        x: offsetX + c.x * scale,
        y: offsetY + c.y * scale,
      },
    };
  };

  const runFrameHooks = (ms: number): void => {
    if (frameHooks.size === 0) return;
    const iframeDoc = renderer.getDoc();
    if (!iframeDoc) return;
    const ctx: FrameContext = {
      ms,
      doc: iframeDoc,
      byId: (id) => renderer.byId(id),
      query: (sel) => renderer.query(sel),
      rect: getRect,
      cursor: getCursor,
    };
    for (const fn of frameHooks) fn(ms, ctx);
  };

  const stopRaf = (): void => {
    if (rafId) {
      cancelAnimationFrame(rafId);
      rafId = 0;
    }
  };

  const finishPlayUntil = (e?: unknown): void => {
    const resolve = playUntilResolve;
    playUntilResolve = null;
    playUntilTarget = null;
    if (resolve) resolve(e);
  };

  // A frame that throws stops playback and fails the pending playUntil(): it never hangs.
  const tick = (now: number): void => {
    try {
      step(now);
    } catch (e) {
      playing = false;
      stopRaf();
      finishPlayUntil(e || new Error("playback failed"));
    }
  };

  const step = (now: number): void => {
    if (destroyed || !playing) return;
    const from = currentMs;
    const dt = Math.max(0, now - lastWallMs);
    lastWallMs = now;
    let nextMs = currentMs + dt * rate;

    if (playUntilTarget !== null && nextMs >= playUntilTarget) {
      nextMs = playUntilTarget;
      currentMs = nextMs;
      renderer.seek(nextMs, true);
      emit("time", { ms: currentMs, durationMs: dur(), from });
      runFrameHooks(currentMs);
      pause();
      finishPlayUntil();
      return;
    }

    if (dur() > 0 && nextMs >= dur()) {
      if (loop && playUntilTarget === null) {
        nextMs = 0;
      } else {
        nextMs = dur();
        currentMs = nextMs;
        renderer.seek(nextMs, true);
        emit("time", { ms: currentMs, durationMs: dur(), from });
        runFrameHooks(currentMs);
        pause();
        finishPlayUntil();
        return;
      }
    }

    currentMs = nextMs;
    renderer.seek(nextMs, true);
    emit("time", { ms: currentMs, durationMs: dur(), from });
    runFrameHooks(currentMs);
    rafId = requestAnimationFrame(tick);
  };

  const seek = async (ms: number): Promise<void> => {
    if (destroyed) return;
    const clamped = Math.max(0, dur() > 0 ? Math.min(ms, dur()) : ms);
    currentMs = clamped;
    renderer.seek(clamped, false);
    await renderer.media?.settled();
    emit("time", { ms: currentMs, durationMs: dur() });
    runFrameHooks(currentMs);
    // Resolve only when the frame is complete (canvas drawn, images decoded, fonts ready).
    await renderer.settle();
  };

  const play = (): void => {
    if (destroyed || playing) return;
    if (dur() > 0 && currentMs >= dur()) {
      currentMs = 0;
      renderer.seek(0, false);
    }
    playing = true;
    lastWallMs = typeof performance !== "undefined" ? performance.now() : Date.now();
    renderer.syncPlaybackState(true, rate, currentMs);
    emitState();
    rafId = requestAnimationFrame(tick);
  };

  const pause = (): void => {
    if (destroyed) return;
    const wasPlaying = playing;
    playing = false;
    stopRaf();
    renderer.syncPlaybackState(false, rate, currentMs);
    if (wasPlaying) emitState();
    finishPlayUntil();
  };

  const playUntil = (targetMs: number): Promise<void> => {
    if (destroyed) return Promise.resolve();
    const clamped = Math.max(0, dur() > 0 ? Math.min(targetMs, dur()) : targetMs);
    if (clamped <= currentMs) {
      return seek(clamped);
    }
    finishPlayUntil();
    playUntilTarget = clamped;
    return new Promise<void>((resolve, reject) => {
      playUntilResolve = (e) => (e ? reject(e) : resolve());
      play();
    });
  };

  const setRate = (nextRate: number): void => {
    if (!Number.isFinite(nextRate) || nextRate <= 0) return;
    rate = nextRate;
    renderer.syncPlaybackState(playing, rate, currentMs);
    emitState();
  };

  const setCopyMode = (enabled: boolean): void => {
    copyMode = Boolean(enabled);
    renderer.setCopyMode(copyMode);
    emitState();
  };

  // A live stream appends events: the index is rebuilt when the timeline grew.
  let cachedSearchIndex: Array<{ ms: number; nodeId: number; text: string }> | null = null;
  let indexedEvents = 0;
  const search = (query: string): SearchHit[] => {
    const q = query.trim().toLowerCase();
    if (!q) return [];
    if (!cachedSearchIndex || indexedEvents !== doc.events.length) {
      cachedSearchIndex = indexSearchableTimeline(doc);
      indexedEvents = doc.events.length;
    }
    const hits: SearchHit[] = [];
    for (const entry of cachedSearchIndex) {
      const idx = entry.text.toLowerCase().indexOf(q);
      if (idx === -1) continue;
      hits.push({
        ms: entry.ms,
        nodeId: entry.nodeId,
        snippet: makeSnippet(entry.text, idx, q.length),
        rect: getRect(entry.nodeId),
      });
    }
    return hits;
  };

  // media.min.js: pixels, synced media, recorded animations and transitions, videos' boxes.
  if (doc.events.some(([, c, p]) => {
    const q = (c === "kf" ? p.frame : p) as { trans?: unknown; tr?: unknown; vstyle?: unknown; anims?: unknown; anim?: unknown };
    return /^(tile|can|media)$/.test(c) || !!(q.trans || q.tr || q.vstyle || q.anims || q.anim);
  })) {
    const m = await loadMedia(opts.mediaModule);
    if (m && !destroyed) renderer.media = m.create({ doc, assetUrls, byId: (id) => renderer.byId(id) });
    // Never drop pixels silently: without the module canvases and videos replay empty.
    else if (!m) console.error("domcast: media.min.js not loaded; canvas, tile and media pixels will not show");
  }

  // Render initial frame synchronously at t = 0
  await seek(0);
  if (opts.autoplay) play();

  return {
    renderer,

    seek,
    play,
    pause,
    playUntil,
    setRate,
    rect: getRect,
    cursor: getCursor,
    node: (id: number) => renderer.byId(id),
    nodeId: (n: Node) => renderer.idOf(n),
    injectCSS: (css: string) => renderer.injectCSS(css),
    onFrame: (fn) => {
      frameHooks.add(fn);
      return () => {
        frameHooks.delete(fn);
      };
    },
    setCopyMode,
    search,
    on: (event, fn) => {
      let set = listeners.get(event);
      if (!set) {
        set = new Set();
        listeners.set(event, set);
      }
      set.add(fn as (p: unknown) => void);
      return () => {
        set?.delete(fn as (p: unknown) => void);
      };
    },
    doc: () => doc,
    meta: () => ({
      ...playerMeta,
      viewport: { ...renderer.getViewport() },
      pages: [...playerMeta.pages],
      clicks: [...playerMeta.clicks],
      markers: [...playerMeta.markers],
    }),
    destroy: () => {
      if (destroyed) return;
      destroyed = true;
      playing = false;
      stopRaf();
      finishPlayUntil();
      resizeObserver?.disconnect();
      resizeObserver = null;
      frameHooks.clear();
      listeners.clear();
      renderer.destroy();
      stageEl.remove();
      decoded.dispose();
    },
  };
}
