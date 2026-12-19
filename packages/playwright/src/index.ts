import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import type {
  AssetHint,
  DcastDocument,
  DcastEvent,
  DcastMeta,
} from "@domcast/capture";
import {
  DCAST_MAGIC,
  FLAG_HAS_AUDIO,
  FLAG_HAS_TRACE,
  FLAG_SANITIZED,
  buildAssetTable,
  encodeDcast,
  hashAssetBytes,
  sanitizeDocument,
  type StoredAsset,
} from "./codec";
import { rewriteCssUrls, rewriteEventsAssets } from "./rewrite";

export {
  DCAST_MAGIC,
  FLAG_HAS_AUDIO,
  FLAG_HAS_TRACE,
  FLAG_SANITIZED,
  encodeDcast,
  hashAssetBytes,
  sanitizeDocument,
};
export type { StoredAsset };

export interface PlaywrightFrameLike {
  url(): string;
  title?(): Promise<string>;
}

export interface PlaywrightRequestLike {
  resourceType?(): string;
}

export interface PlaywrightResponseLike {
  url(): string;
  status(): number;
  headers(): Record<string, string>;
  body(): Promise<Buffer | Uint8Array>;
  request?(): PlaywrightRequestLike;
}

export interface PlaywrightBindingSource {
  page?: unknown;
  frame?: unknown;
}

/**
 * Duck-typed Playwright `Page` interface so `playwright` / `playwright-core`
 * remains an optional peer dependency with zero forced install weight.
 */
export interface PlaywrightPageLike {
  addInitScript(
    script: string | { content?: string; path?: string },
  ): Promise<void>;
  exposeBinding?(
    name: string,
    callback: (source: PlaywrightBindingSource, ...args: any[]) => unknown,
  ): Promise<void>;
  exposeFunction?(
    name: string,
    callback: (...args: any[]) => unknown,
  ): Promise<void>;
  on(event: string, listener: (...args: any[]) => void): unknown;
  off?(event: string, listener: (...args: any[]) => void): unknown;
  removeListener?(event: string, listener: (...args: any[]) => void): unknown;
  evaluate<T = unknown, A = unknown>(
    pageFunction: string | ((arg: A) => T | Promise<T>),
    arg?: A,
  ): Promise<T>;
  mainFrame?(): PlaywrightFrameLike;
  url?(): string;
  title?(): Promise<string>;
  viewportSize?(): { width: number; height: number } | null;
}

export interface AttachDomcastOptions {
  /** Capture console & fetch/XHR trace events (`log`/`net`). Defaults to false. */
  trace?: boolean;
  /** Target FPS for canvas/video bitmap snapshots (0 disables). Defaults to 5. */
  canvasFps?: number;
  /** Periodic keyframe interval in ms. Defaults to 5000. */
  keyframeIntervalMs?: number;
  /** Periodic keyframe mutation threshold. Defaults to 500. */
  keyframeMutationThreshold?: number;
  /** Include HTML comment nodes (`#c`). Defaults to false. */
  includeComments?: boolean;
  /** Augment :hover/:focus/:focus-visible/:active selectors with .dc-* classes. Defaults to true. */
  augmentPseudoStates?: boolean;
  /** Override the capture hook script source (defaults to `@domcast/capture/capture-hook.iife.js`). */
  hookScript?: string;
  /** Capture network response assets into the `.dcast` binary pack. Defaults to true. */
  captureAssets?: boolean;
  /** Include original URLs in `assets[hash].origUrl`. Defaults to true. */
  keepOrigUrl?: boolean;
  /** Immediately inject & start on the currently loaded page if possible. Defaults to true. */
  injectCurrent?: boolean;
}

export interface MarkOptions {
  label?: string;
  selector?: string;
  data?: unknown;
}

export interface SaveOptions {
  /** Enforce SCHEMA.md Section 5 sanitizer rules and set `FLAG_SANITIZED`. Defaults to true. */
  sanitize?: boolean;
}

export interface SaveResult {
  path: string;
  bytes: number;
  events: number;
  assets: number;
  durationMs: number;
}

export interface PlaywrightDomcast {
  mark(name: string, opts?: MarkOptions): Promise<void>;
  stop(): Promise<DcastDocument>;
  save(filePath: string, opts?: SaveOptions): Promise<SaveResult>;
  events(): DcastEvent[];
  document(): DcastDocument;
}

const ASSET_RESOURCE_TYPES = new Set([
  "image",
  "font",
  "stylesheet",
  "media",
]);

const ASSET_URL_EXT_RE =
  /\.(?:png|jpe?g|webp|gif|avif|svg|ico|woff2?|ttf|otf|eot|css|mp4|webm|ogg|mp3|wav)(?:[?#]|$)/i;

const GENERATOR_VERSION = "domcast-playwright/1.0.0";

declare const __DOMCAST_MODULE_URL__: string | undefined;

let cachedHookSource: string | null = null;

function loadCaptureHookSource(): string {
  if (cachedHookSource !== null) return cachedHookSource;
  const req =
    typeof require === "function" && typeof require.resolve === "function"
      ? require
      : createRequire(
          typeof __DOMCAST_MODULE_URL__ === "string" && __DOMCAST_MODULE_URL__
            ? __DOMCAST_MODULE_URL__
            : import.meta.url,
        );

  let hookPath: string;
  try {
    hookPath = req.resolve("@domcast/capture/capture-hook.iife.js");
  } catch {
    const pkgPath = req.resolve("@domcast/capture/package.json");
    hookPath = path.join(path.dirname(pkgPath), "dist", "capture-hook.iife.js");
  }
  cachedHookSource = readFileSync(hookPath, "utf8");
  return cachedHookSource;
}

function buildInitScript(
  hookSource: string,
  opts: AttachDomcastOptions,
): string {
  const captureOpts = JSON.stringify({
    trace: Boolean(opts.trace),
    canvasFps: opts.canvasFps ?? 5,
    keyframeIntervalMs: opts.keyframeIntervalMs ?? 5000,
    keyframeMutationThreshold: opts.keyframeMutationThreshold ?? 500,
    includeComments: Boolean(opts.includeComments),
    augmentPseudoStates: opts.augmentPseudoStates ?? true,
    bridge: true,
  });

  return [
    "(function(){",
    "  try { if (window !== window.top) return; } catch (_) { return; }",
    "  if (!window.__domcastCapture) {",
    hookSource,
    "  }",
    "  if (window.__domcastController && window.__domcastController.isRecording) return;",
    "  if (window.__domcastCapture && typeof window.__domcastCapture.createCapture === 'function') {",
    `    var __dc = window.__domcastCapture.createCapture(${captureOpts});`,
    "    window.__domcastController = __dc;",
    "    __dc.start();",
    "  }",
    "})();",
  ].join("\n");
}

function getHeaderCaseInsensitive(
  headers: Record<string, string>,
  name: string,
): string {
  const target = name.toLowerCase();
  for (const [k, v] of Object.entries(headers)) {
    if (k.toLowerCase() === target) return v;
  }
  return "";
}

function isCapturableAssetResponse(res: PlaywrightResponseLike): {
  capture: boolean;
  mime: string;
} {
  const status = res.status();
  if (status < 200 || status >= 300) {
    return { capture: false, mime: "" };
  }
  const url = res.url();
  if (!url.startsWith("http://") && !url.startsWith("https://")) {
    return { capture: false, mime: "" };
  }

  const contentType = getHeaderCaseInsensitive(res.headers(), "content-type")
    .split(";")[0]
    .trim()
    .toLowerCase();

  const resType = res.request?.()?.resourceType?.()?.toLowerCase() ?? "";

  if (
    ASSET_RESOURCE_TYPES.has(resType) ||
    contentType.startsWith("image/") ||
    contentType.startsWith("font/") ||
    contentType === "text/css" ||
    contentType.startsWith("audio/") ||
    contentType.startsWith("video/") ||
    contentType.includes("font") ||
    contentType === "image/svg+xml" ||
    (resType !== "document" &&
      resType !== "xhr" &&
      resType !== "fetch" &&
      resType !== "script" &&
      ASSET_URL_EXT_RE.test(url))
  ) {
    return {
      capture: true,
      mime: contentType || guessMimeFromUrl(url),
    };
  }

  return { capture: false, mime: "" };
}

function guessMimeFromUrl(url: string): string {
  const lower = url.toLowerCase().split(/[?#]/)[0];
  if (lower.endsWith(".svg")) return "image/svg+xml";
  if (lower.endsWith(".png")) return "image/png";
  if (lower.endsWith(".webp")) return "image/webp";
  if (lower.endsWith(".jpg") || lower.endsWith(".jpeg")) return "image/jpeg";
  if (lower.endsWith(".gif")) return "image/gif";
  if (lower.endsWith(".avif")) return "image/avif";
  if (lower.endsWith(".ico")) return "image/x-icon";
  if (lower.endsWith(".woff2")) return "font/woff2";
  if (lower.endsWith(".woff")) return "font/woff";
  if (lower.endsWith(".ttf")) return "font/ttf";
  if (lower.endsWith(".otf")) return "font/otf";
  if (lower.endsWith(".css")) return "text/css";
  return "application/octet-stream";
}

function decodeDataUrl(dataUrl: string): { bytes: Uint8Array; mime: string } | null {
  const commaIdx = dataUrl.indexOf(",");
  if (!dataUrl.startsWith("data:") || commaIdx === -1) return null;
  const meta = dataUrl.slice(5, commaIdx);
  const data = dataUrl.slice(commaIdx + 1);
  const isBase64 = meta.endsWith(";base64");
  const mime = (isBase64 ? meta.slice(0, -7) : meta) || "application/octet-stream";
  const bytes = isBase64
    ? new Uint8Array(Buffer.from(data, "base64"))
    : new Uint8Array(Buffer.from(decodeURIComponent(data), "utf8"));
  return { bytes, mime };
}

function cloneAndStampEpoch(event: DcastEvent, t: number, epoch: number): DcastEvent {
  const [, code, payload] = event;
  if (payload && typeof payload === "object" && "epoch" in payload) {
    return [t, code, { ...payload, epoch }] as DcastEvent;
  }
  return [t, code, payload] as DcastEvent;
}

function detachListener(
  page: PlaywrightPageLike,
  event: string,
  listener: (...args: any[]) => void,
): void {
  if (typeof page.off === "function") {
    page.off(event, listener);
  } else if (typeof page.removeListener === "function") {
    page.removeListener(event, listener);
  }
}

/**
 * Attach `@domcast/capture` to a Playwright `Page` for multi-page `.dcast` v1 recording.
 * Injects the capture hook via `addInitScript`, exposes `__domcastEmit` / `__domcastAsset`
 * bindings, tracks main-frame navigation epochs, captures real network asset bytes via
 * `page.on("response")`, and writes a verified SCHEMA.md v1 binary `.dcast` file on `save()`.
 */
export async function attachDomcast(
  page: PlaywrightPageLike,
  opts: AttachDomcastOptions = {},
): Promise<PlaywrightDomcast> {
  const captureAssets = opts.captureAssets !== false;
  const keepOrigUrl = opts.keepOrigUrl !== false;
  const hookSource = opts.hookScript ?? loadCaptureHookSource();
  const initScript = buildInitScript(hookSource, opts);

  const sessionStartMs = Date.now();
  const createdAt = new Date(sessionStartMs).toISOString();

  let epoch = 0;
  let epochStartMs = 0;
  let lastTimestamp = 0;
  let stopped = false;
  let sawFirstNav = false;

  const rawEvents: DcastEvent[] = [];
  const pages: DcastMeta["pages"] = [];
  const markers: NonNullable<DcastMeta["markers"]> = [];
  const assetMap = new Map<string, StoredAsset>();
  const urlToHash = new Map<string, string>();
  const cssAssets: Array<{ hash: string; url: string }> = [];
  const pendingResponses = new Set<Promise<void>>();

  let lastTitle = "";
  let lastUrl = page.url?.() ?? "";
  let lastViewport = {
    w: page.viewportSize?.()?.width ?? 1280,
    h: page.viewportSize?.()?.height ?? 720,
    dpr: 1,
  };
  let lastColorScheme: "light" | "dark" = "light";

  const recordAssetBytes = (
    url: string,
    bytes: Uint8Array,
    mime: string,
  ): string => {
    const hash = hashAssetBytes(bytes);
    if (!assetMap.has(hash)) {
      const entry: StoredAsset = { bytes, mime: mime || "application/octet-stream" };
      if (keepOrigUrl && url) entry.origUrl = url;
      assetMap.set(hash, entry);
      if (mime === "text/css" && url) {
        cssAssets.push({ hash, url });
      }
    }
    if (url) urlToHash.set(url, hash);
    return hash;
  };

  const handleEmit = (event: DcastEvent): void => {
    if (stopped || !Array.isArray(event) || event.length < 3) return;
    const rawT = typeof event[0] === "number" && Number.isFinite(event[0]) ? event[0] : 0;
    const t = Math.max(lastTimestamp, Math.round(epochStartMs + Math.max(0, rawT)));
    lastTimestamp = t;

    const stamped = cloneAndStampEpoch(event, t, epoch);
    rawEvents.push(stamped);

    const [, code, payload] = stamped;
    if (code === "kf") {
      lastUrl = payload.frame.url || lastUrl;
      lastTitle = payload.frame.title || lastTitle;
      lastViewport = { ...payload.frame.vp };
      if (payload.frame.colorScheme) lastColorScheme = payload.frame.colorScheme;
      if (!pages.some((p) => p.epoch === epoch)) {
        pages.push({ t, url: lastUrl, title: lastTitle, epoch });
      }
    } else if (code === "nav") {
      lastUrl = payload.url || lastUrl;
      lastTitle = payload.title || lastTitle;
      const existing = pages.find((p) => p.epoch === epoch);
      if (!existing) {
        pages.push({ t, url: lastUrl, title: lastTitle, epoch });
      } else if (payload.kind === "spa") {
        pages.push({ t, url: lastUrl, title: lastTitle, epoch });
      }
    } else if (code === "vp") {
      lastViewport = { ...payload };
    } else if (code === "mark") {
      markers.push({
        t,
        name: payload.name,
        ...(payload.label !== undefined ? { label: payload.label } : {}),
        ...(payload.id !== undefined ? { targetId: payload.id } : {}),
        ...(payload.data !== undefined ? { data: payload.data } : {}),
      });
    }
  };

  const handleAsset = (
    url: string,
    bytesOrHint?: AssetHint | Uint8Array | Record<string, unknown>,
  ): string | undefined => {
    if (!bytesOrHint) {
      const existing = urlToHash.get(url);
      return existing ? `dcast://a/${existing}` : undefined;
    }

    if (bytesOrHint instanceof Uint8Array) {
      const hash = recordAssetBytes(url, bytesOrHint, guessMimeFromUrl(url));
      return `dcast://a/${hash}`;
    }

    const hint = bytesOrHint as Partial<AssetHint>;
    if (hint.bytes instanceof Uint8Array) {
      const hash = recordAssetBytes(
        url || hint.url || "",
        hint.bytes,
        hint.mime || guessMimeFromUrl(url || hint.url || ""),
      );
      return `dcast://a/${hash}`;
    }
    if (typeof hint.dataUrl === "string") {
      const decoded = decodeDataUrl(hint.dataUrl);
      if (decoded) {
        const hash = recordAssetBytes(
          url || hint.url || "",
          decoded.bytes,
          hint.mime || decoded.mime,
        );
        return `dcast://a/${hash}`;
      }
    }

    const existing = urlToHash.get(url || hint.url || "");
    return existing ? `dcast://a/${existing}` : undefined;
  };

  const isMainFrame = (frame: PlaywrightFrameLike | undefined): boolean => {
    if (!frame) return false;
    if (typeof page.mainFrame !== "function") return true;
    try {
      return frame === page.mainFrame();
    } catch {
      return true;
    }
  };

  const onFrameNavigated = (frame: PlaywrightFrameLike): void => {
    if (stopped || !isMainFrame(frame)) return;
    const url = frame.url?.() ?? "";
    if (rawEvents.length === 0 && !sawFirstNav) {
      sawFirstNav = true;
      lastUrl = url || lastUrl;
      return;
    }
    sawFirstNav = true;
    epoch += 1;
    epochStartMs = Math.max(lastTimestamp, Date.now() - sessionStartMs);
    lastTimestamp = epochStartMs;
    lastUrl = url || lastUrl;
    pages.push({ t: epochStartMs, url: lastUrl, title: lastTitle, epoch });
  };

  const onResponse = (res: PlaywrightResponseLike): void => {
    if (stopped || !captureAssets) return;
    const { capture, mime } = isCapturableAssetResponse(res);
    if (!capture) return;
    const url = res.url();

    const task = (async () => {
      try {
        const raw = await res.body();
        if (!raw || raw.byteLength === 0) return;
        const bytes =
          raw instanceof Uint8Array
            ? new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength)
            : new Uint8Array(raw);
        recordAssetBytes(url, bytes, mime);
      } catch {
        // Redirects, aborted requests, or closed pages have no readable body.
      }
    })();

    pendingResponses.add(task);
    void task.finally(() => pendingResponses.delete(task));
  };

  const expose = async (
    name: string,
    fn: (...args: any[]) => unknown,
  ): Promise<void> => {
    try {
      if (typeof page.exposeBinding === "function") {
        await page.exposeBinding(name, (_source, ...args) => fn(...args));
      } else if (typeof page.exposeFunction === "function") {
        await page.exposeFunction(name, fn);
      }
    } catch {
      // Ignore if already exposed on this page instance.
    }
  };

  await expose("__domcastEmit", handleEmit);
  await expose("__domcastAsset", handleAsset);

  page.on("framenavigated", onFrameNavigated);
  page.on("response", onResponse);

  await page.addInitScript(initScript);

  if (opts.injectCurrent !== false && typeof page.evaluate === "function") {
    try {
      await page.evaluate(initScript);
    } catch {
      // Current document may be about:blank or mid-navigation; addInitScript covers next load.
    }
  }

  const flushAndStopPage = async (): Promise<void> => {
    if (typeof page.evaluate !== "function") return;
    try {
      await page.evaluate(
        "(function(){var c=typeof window!=='undefined'&&window.__domcastController;if(c){if(c.flush)c.flush();if(c.stop)c.stop();}})()",
      );
    } catch {
      // Page may already be closed or navigated away.
    }
  };

  const buildAssetMapWithRewrittenCss = (): Map<string, StoredAsset> => {
    const lookup = (absUrl: string) => urlToHash.get(absUrl);
    const finalAssets = new Map<string, StoredAsset>(assetMap);
    for (const cssRef of cssAssets) {
      const entry = assetMap.get(cssRef.hash);
      if (!entry) continue;
      const cssText = Buffer.from(entry.bytes).toString("utf8");
      const rewritten = rewriteCssUrls(cssText, cssRef.url, lookup);
      if (rewritten !== cssText) {
        finalAssets.set(cssRef.hash, {
          ...entry,
          bytes: new Uint8Array(Buffer.from(rewritten, "utf8")),
        });
      }
    }
    return finalAssets;
  };

  const buildDocument = (): DcastDocument => {
    const lookup = (absUrl: string) => urlToHash.get(absUrl);
    const finalAssets = buildAssetMapWithRewrittenCss();

    const sortedEvents = rawEvents
      .slice()
      .sort((a, b) => a[0] - b[0]);
    const rewrittenEvents = rewriteEventsAssets(sortedEvents, lookup);
    const durationMs =
      rewrittenEvents.length > 0
        ? rewrittenEvents[rewrittenEvents.length - 1][0]
        : Math.max(0, lastTimestamp);

    const finalPages =
      pages.length > 0
        ? pages.map((p) => ({ ...p }))
        : [{ t: 0, url: lastUrl, title: lastTitle, epoch: 0 }];

    const meta: DcastMeta = {
      createdAt,
      generator: GENERATOR_VERSION,
      title: lastTitle,
      url: finalPages[0]?.url || lastUrl,
      viewport: { ...lastViewport },
      colorScheme: lastColorScheme,
      durationMs,
      pages: finalPages,
      ...(markers.length > 0 ? { markers: markers.map((m) => ({ ...m })) } : {}),
    };

    const { entries } = buildAssetTable(finalAssets);
    return {
      v: 1,
      meta,
      assets: entries,
      events: rewrittenEvents,
    };
  };

  const stop = async (): Promise<DcastDocument> => {
    if (!stopped) {
      await flushAndStopPage();
      stopped = true;
      detachListener(page, "framenavigated", onFrameNavigated);
      detachListener(page, "response", onResponse);
    }
    if (pendingResponses.size > 0) {
      await Promise.allSettled(Array.from(pendingResponses));
    }
    return buildDocument();
  };

  return {
    async mark(name: string, markOpts?: MarkOptions): Promise<void> {
      const t = Math.max(lastTimestamp, Date.now() - sessionStartMs);
      lastTimestamp = t;
      const payload: {
        name: string;
        label?: string;
        sel?: string;
        data?: unknown;
      } = { name };
      if (markOpts?.label !== undefined) payload.label = markOpts.label;
      if (markOpts?.selector !== undefined) payload.sel = markOpts.selector;
      if (markOpts?.data !== undefined) payload.data = markOpts.data;

      rawEvents.push([t, "mark", payload]);
      markers.push({
        t,
        name,
        ...(markOpts?.label !== undefined ? { label: markOpts.label } : {}),
        ...(markOpts?.data !== undefined ? { data: markOpts.data } : {}),
      });
    },

    stop,

    async save(filePath: string, saveOpts?: SaveOptions): Promise<SaveResult> {
      const doc = await stop();
      const assets = buildAssetMapWithRewrittenCss();
      const packed = encodeDcast(doc, assets, {
        hasTrace: Boolean(opts.trace),
        sanitized: saveOpts?.sanitize !== false,
      });
      const resolvedPath = path.resolve(filePath);
      mkdirSync(path.dirname(resolvedPath), { recursive: true });
      writeFileSync(resolvedPath, packed);
      return {
        path: resolvedPath,
        bytes: packed.byteLength,
        events: doc.events.length,
        assets: Object.keys(doc.assets).length,
        durationMs: doc.meta.durationMs,
      };
    },

    events(): DcastEvent[] {
      return rawEvents.slice().sort((a, b) => a[0] - b[0]);
    },

    document(): DcastDocument {
      return buildDocument();
    },
  };
}
