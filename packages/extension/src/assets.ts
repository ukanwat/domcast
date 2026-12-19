import type { SerializedAssetHint, StoredAssetRecord } from "./messages";

const HEX_CHARS = "0123456789abcdef";

/** Convert bytes to lowercase hex string. */
export function bytesToHex(bytes: Uint8Array): string {
  let out = "";
  for (let i = 0; i < bytes.length; i++) {
    const b = bytes[i];
    out += HEX_CHARS[(b >> 4) & 0xf] + HEX_CHARS[b & 0xf];
  }
  return out;
}

/**
 * Compute 16-hex-char lowercase SHA-256 prefix matching SCHEMA.md §2.
 * Works natively in Chrome MV3 service worker, browsers, and Node 19+.
 */
export async function sha256Short(bytes: Uint8Array): Promise<string> {
  const buf = bytes.slice().buffer as ArrayBuffer;
  const digest = await crypto.subtle.digest("SHA-256", buf);
  return bytesToHex(new Uint8Array(digest).subarray(0, 8));
}

/** Chunk-safe Uint8Array -> base64 encoder. */
export function uint8ToBase64(bytes: Uint8Array): string {
  const CHUNK = 0x8000;
  let binary = "";
  for (let i = 0; i < bytes.length; i += CHUNK) {
    const slice = bytes.subarray(i, Math.min(i + CHUNK, bytes.length));
    binary += String.fromCharCode(...slice);
  }
  return btoa(binary);
}

/** base64 -> Uint8Array decoder. */
export function base64ToUint8(b64: string): Uint8Array {
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

/** Decode a data: URI into bytes + MIME type. Returns null on non-data or malformed URIs. */
export function parseDataUrl(dataUrl: string): { mime: string; bytes: Uint8Array } | null {
  const m = dataUrl.match(/^data:([^;,]*)(;base64)?,(.*)$/s);
  if (!m) return null;
  const mime = m[1] || "application/octet-stream";
  const isBase64 = Boolean(m[2]);
  const payload = m[3];
  if (isBase64) {
    return { mime, bytes: base64ToUint8(payload) };
  }
  const decoded = decodeURIComponent(payload);
  return { mime, bytes: new TextEncoder().encode(decoded) };
}

/** Guess a clean MIME type when a response omits Content-Type. */
export function guessMimeFromUrl(url: string, fallback = "application/octet-stream"): string {
  const clean = url.split(/[?#]/, 1)[0].toLowerCase();
  if (clean.endsWith(".woff2")) return "font/woff2";
  if (clean.endsWith(".woff")) return "font/woff";
  if (clean.endsWith(".ttf")) return "font/ttf";
  if (clean.endsWith(".otf")) return "font/otf";
  if (clean.endsWith(".svg")) return "image/svg+xml";
  if (clean.endsWith(".webp")) return "image/webp";
  if (clean.endsWith(".png")) return "image/png";
  if (clean.endsWith(".jpg") || clean.endsWith(".jpeg")) return "image/jpeg";
  if (clean.endsWith(".gif")) return "image/gif";
  if (clean.endsWith(".avif")) return "image/avif";
  if (clean.endsWith(".ico")) return "image/x-icon";
  if (clean.endsWith(".css")) return "text/css; charset=utf-8";
  if (clean.endsWith(".mp4")) return "video/mp4";
  if (clean.endsWith(".webm")) return "video/webm";
  if (clean.endsWith(".ogg") || clean.endsWith(".opus")) return "audio/ogg; codecs=opus";
  return fallback;
}

/** Resolve a URL safely against a base URL. */
export function safeResolveUrl(raw: string, baseUrl?: string): string {
  const trimmed = raw.trim();
  if (
    !trimmed ||
    trimmed.startsWith("#") ||
    trimmed.startsWith("data:") ||
    trimmed.startsWith("blob:") ||
    trimmed.startsWith("dcast:")
  ) {
    return trimmed;
  }
  try {
    return new URL(trimmed, baseUrl).href;
  } catch {
    return trimmed;
  }
}

export function isFetchableHttpUrl(url: string): boolean {
  return url.startsWith("http://") || url.startsWith("https://");
}

/** Extract unique external http(s) URLs from CSS `url(...)` and `@import "..."` rules. */
export function extractCssUrls(css: string, baseUrl?: string): string[] {
  const found = new Set<string>();
  const urlRe = /url\(\s*(?:"((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)'|([^)'"]*))\s*\)/gi;
  for (const match of css.matchAll(urlRe)) {
    const raw = (match[1] ?? match[2] ?? match[3] ?? "").trim();
    const resolved = safeResolveUrl(raw, baseUrl);
    if (isFetchableHttpUrl(resolved)) found.add(resolved);
  }
  const importRe = /@import\s+(?:"((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)')/gi;
  for (const match of css.matchAll(importRe)) {
    const raw = (match[1] ?? match[2] ?? "").trim();
    const resolved = safeResolveUrl(raw, baseUrl);
    if (isFetchableHttpUrl(resolved)) found.add(resolved);
  }
  return Array.from(found);
}

/** Rewrite CSS `url(...)` and `@import "..."` references using a URL -> hash map. */
export function rewriteCssUrlsWithMap(
  css: string,
  baseUrl: string | undefined,
  urlToHash: Map<string, string>,
): string {
  let out = css.replace(
    /url\(\s*(?:"((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)'|([^)'"]*))\s*\)/gi,
    (full, dq: string | undefined, sq: string | undefined, uq: string | undefined) => {
      const raw = (dq ?? sq ?? uq ?? "").trim();
      if (!raw || raw.startsWith("dcast://a/") || raw.startsWith("data:") || raw.startsWith("#")) {
        return full;
      }
      const direct = urlToHash.get(raw);
      const resolved = safeResolveUrl(raw, baseUrl);
      const hash = direct ?? urlToHash.get(resolved);
      if (hash) {
        return `url("dcast://a/${hash}")`;
      }
      // Strip unresolved external http(s) URLs to uphold the zero-external-URL invariant
      if (isFetchableHttpUrl(resolved)) {
        return 'url("")';
      }
      return full;
    },
  );
  out = out.replace(
    /@import\s+(?:"((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)')([^;]*);/gi,
    (full, dq: string | undefined, sq: string | undefined) => {
      const raw = (dq ?? sq ?? "").trim();
      const resolved = safeResolveUrl(raw, baseUrl);
      if (isFetchableHttpUrl(resolved)) {
        return "/* external @import inlined or stripped */";
      }
      return full;
    },
  );
  return out;
}

export interface AssetStoreAdapter {
  putAsset(asset: StoredAssetRecord): Promise<boolean>;
  hasFetchedUrl(url: string): boolean;
  recordUrlHash(url: string, hash: string): void;
  recordStylesheet(url: string, css: string): void;
}

/**
 * Fetch a discovered asset URL CORS-free from the MV3 background service worker
 * (with `credentials: "include"`), compute its 16-hex SHA-256 hash, deduplicate,
 * and store raw bytes in IndexedDB. Recursively fetches CSS subresources for
 * CORS-blocked `<link rel="stylesheet">` hints.
 */
export async function processAssetHint(
  hint: SerializedAssetHint,
  store: AssetStoreAdapter,
  options: { maxCssDepth?: number; maxSubresources?: number; _depth?: number; _seen?: Set<string> } = {},
): Promise<{ hash: string | null; isNew: boolean }> {
  const depth = options._depth ?? 0;
  const maxDepth = options.maxCssDepth ?? 2;
  const maxSub = options.maxSubresources ?? 64;
  const seen = options._seen ?? new Set<string>();

  const targetUrl = safeResolveUrl(hint.url, hint.baseUrl);
  if (seen.has(targetUrl)) {
    return { hash: null, isNew: false };
  }
  seen.add(targetUrl);

  // 1. Inline bytes already captured by @domcast/capture (canvas/video/blob-image)
  if (hint.bytesBase64) {
    const bytes = base64ToUint8(hint.bytesBase64);
    const mime = hint.mime || guessMimeFromUrl(targetUrl, "image/webp");
    const hash = await sha256Short(bytes);
    const isNew = await store.putAsset({ hash, mime, bytes, origUrl: hint.url });
    store.recordUrlHash(hint.url, hash);
    if (targetUrl !== hint.url) store.recordUrlHash(targetUrl, hash);
    return { hash, isNew };
  }

  // 2. Data URL hint
  if (hint.dataUrl) {
    const parsed = parseDataUrl(hint.dataUrl);
    if (parsed) {
      const hash = await sha256Short(parsed.bytes);
      const isNew = await store.putAsset({
        hash,
        mime: hint.mime || parsed.mime,
        bytes: parsed.bytes,
        origUrl: hint.url,
      });
      store.recordUrlHash(hint.url, hash);
      if (targetUrl !== hint.url) store.recordUrlHash(targetUrl, hash);
      return { hash, isNew };
    }
  }

  // 3. External http(s) URL fetch (CORS-free in background SW when host perm is granted)
  if (!isFetchableHttpUrl(targetUrl) || store.hasFetchedUrl(targetUrl)) {
    return { hash: null, isNew: false };
  }

  try {
    const res = await fetch(targetUrl, { credentials: "include" });
    if (!res.ok) return { hash: null, isNew: false };
    const buf = await res.arrayBuffer();
    const bytes = new Uint8Array(buf);
    const contentType = res.headers.get("content-type")?.split(";")[0]?.trim();
    const mime = contentType || hint.mime || guessMimeFromUrl(targetUrl);

    if (hint.kind === "link" || mime.includes("text/css")) {
      const cssText = new TextDecoder().decode(bytes);
      store.recordStylesheet(targetUrl, cssText);
      // Recursively fetch referenced fonts/images inside the stylesheet
      if (depth < maxDepth) {
        const subUrls = extractCssUrls(cssText, targetUrl).slice(0, maxSub);
        await Promise.all(
          subUrls.map((subUrl) =>
            processAssetHint(
              { url: subUrl, kind: "css-url", baseUrl: targetUrl },
              store,
              { maxCssDepth: maxDepth, maxSubresources: maxSub, _depth: depth + 1, _seen: seen },
            ),
          ),
        );
      }
      const hash = await sha256Short(bytes);
      const isNew = await store.putAsset({ hash, mime: "text/css; charset=utf-8", bytes, origUrl: targetUrl });
      store.recordUrlHash(hint.url, hash);
      store.recordUrlHash(targetUrl, hash);
      return { hash, isNew };
    }

    const hash = await sha256Short(bytes);
    const isNew = await store.putAsset({ hash, mime, bytes, origUrl: targetUrl });
    store.recordUrlHash(hint.url, hash);
    store.recordUrlHash(targetUrl, hash);
    return { hash, isNew };
  } catch {
    // Host permission not granted or offline/blocked resource; fail gracefully without breaking recording
    return { hash: null, isNew: false };
  }
}

/** Merge sequential MediaRecorder chunks into one contiguous Uint8Array. */
export function concatBytes(chunks: Uint8Array[]): Uint8Array {
  let total = 0;
  for (const c of chunks) total += c.byteLength;
  const out = new Uint8Array(total);
  let off = 0;
  for (const c of chunks) {
    out.set(c, off);
    off += c.byteLength;
  }
  return out;
}
