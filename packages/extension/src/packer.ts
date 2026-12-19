import {
  DCAST_MAGIC,
  FLAG_HAS_AUDIO,
  FLAG_HAS_TRACE,
  FLAG_SANITIZED,
  isForbiddenAttr,
  isForbiddenMeta,
  isForbiddenNode,
  isForbiddenUri,
  type AssetEntry,
  type AudioTrack,
  type CanPayload,
  type CssPayload,
  type DcastDocument,
  type DcastEvent,
  type DcastMeta,
  type DomNode,
  type FrameSnapshot,
  type KfPayload,
  type MutPayload,
  type StyleSheetRecord,
} from "@domcast/player";
import { isFetchableHttpUrl, rewriteCssUrlsWithMap, safeResolveUrl, uint8ToBase64 } from "./assets";

export interface RawAssetInput {
  hash: string;
  mime: string;
  bytes: Uint8Array;
  origUrl?: string;
}

export interface RawAudioInput {
  id: string;
  hash: string;
  mime: string;
  bytes: Uint8Array;
  startMs: number;
  offsetMs?: number;
  gain?: number;
  kind: "mic" | "tab" | "narration";
}

export interface PackDcastInput {
  meta: DcastMeta;
  events: DcastEvent[];
  assets: RawAssetInput[];
  audio?: RawAudioInput[];
  urlMap?: Record<string, string>;
  fetchedStylesheets?: Record<string, string>;
  trace?: boolean;
  stripProvenance?: boolean;
}

const ASSET_URI_ATTRS = new Set([
  "src",
  "poster",
  "xlink:href",
  "data",
  "background",
]);

const CHECK_URI_ATTRS = new Set([
  "href",
  "src",
  "xlink:href",
  "action",
  "formaction",
  "poster",
  "data",
  "background",
]);

function rewriteUrl(
  raw: string,
  baseUrl: string | undefined,
  urlToHash: Map<string, string>,
  preserveHttp: boolean,
): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return "";
  if (isForbiddenUri(trimmed)) return null;
  if (trimmed.startsWith("dcast://a/") || trimmed.startsWith("data:") || trimmed.startsWith("#")) {
    return trimmed;
  }
  const direct = urlToHash.get(trimmed);
  if (direct) return `dcast://a/${direct}`;
  const resolved = safeResolveUrl(trimmed, baseUrl);
  const byResolved = urlToHash.get(resolved);
  if (byResolved) return `dcast://a/${byResolved}`;
  if (preserveHttp && isFetchableHttpUrl(resolved)) {
    return resolved;
  }
  if (isFetchableHttpUrl(resolved)) {
    // Hard SCHEMA.md §2 invariant: no unresolved http(s) asset subresources remain
    return "";
  }
  return trimmed;
}

function sanitizeSrcset(
  value: string,
  baseUrl: string | undefined,
  urlToHash: Map<string, string>,
): string {
  const parts = value.split(",");
  const out: string[] = [];
  for (const part of parts) {
    const trimmed = part.trim();
    if (!trimmed) continue;
    const wsIdx = trimmed.search(/\s/);
    const rawUrl = wsIdx === -1 ? trimmed : trimmed.slice(0, wsIdx);
    const desc = wsIdx === -1 ? "" : trimmed.slice(wsIdx + 1).trim();
    const rewritten = rewriteUrl(rawUrl, baseUrl, urlToHash, false);
    if (rewritten) {
      out.push(desc ? `${rewritten} ${desc}` : rewritten);
    }
  }
  return out.join(", ");
}

function sanitizeCssStrict(
  css: string,
  baseUrl: string | undefined,
  urlToHash: Map<string, string>,
): string {
  if (!css) return "";
  let out = css.replace(/<\/style/gi, "<\\/style");
  // Block dangerous URI schemes in url(...)
  out = out.replace(
    /url\(\s*(?:"((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)'|([^)'"]*))\s*\)/gi,
    (full, dq: string | undefined, sq: string | undefined, uq: string | undefined) => {
      const raw = (dq ?? sq ?? uq ?? "").trim();
      if (isForbiddenUri(raw)) return 'url("")';
      return full;
    },
  );
  // Rewrite asset URLs to dcast://a/<hash> and drop unresolved http(s) URLs
  out = rewriteCssUrlsWithMap(out, baseUrl, urlToHash);
  // Strip legacy script sinks
  out = out.replace(/expression\s*\(/gi, "dc-blocked(");
  out = out.replace(/(-moz-binding|behavior)\s*:/gi, "/* blocked */ --dc-blocked:");
  return out;
}

/**
 * Sanitize and rewrite a DomNode tree strictly per SCHEMA.md §2 & §5.
 */
export function sanitizeDomNode(
  node: DomNode,
  urlToHash: Map<string, string>,
  baseUrl: string | undefined,
  fetchedStylesheets: Record<string, string>,
  injectedSheets?: StyleSheetRecord[],
  inSvg = false,
): DomNode | null {
  const tag = node[1];
  if (tag === "#d" || tag === "#t" || tag === "#c") {
    return node;
  }
  if (tag === "#s") {
    const sNode = node as [number, "#s", "open" | "closed", number[]?, DomNode[]?];
    const cleanChildren: DomNode[] = [];
    if (sNode[4]) {
      for (const ch of sNode[4]) {
        const clean = sanitizeDomNode(ch, urlToHash, baseUrl, fetchedStylesheets, injectedSheets, inSvg);
        if (clean) cleanChildren.push(clean);
      }
    }
    return [sNode[0], "#s", sNode[2], sNode[3], cleanChildren.length > 0 ? cleanChildren : undefined];
  }
  if (tag === "#f") {
    const fNode = node as [number, "#f", FrameSnapshot];
    const frame = sanitizeFrame(fNode[2], urlToHash, fetchedStylesheets);
    return [fNode[0], "#f", frame];
  }

  if (isForbiddenNode(node)) return null;

  const elNode = node as [number, string, Record<string, string>?, DomNode[]?, ("svg" | "math")?];
  const id = elNode[0];
  const lowerTag = tag.toLowerCase();
  const rawAttrs = elNode[2];
  const rawChildren = elNode[3];
  const ns = elNode[4];
  const nextInSvg = inSvg || lowerTag === "svg" || ns === "svg";

  // Check CORS-blocked external stylesheet link — convert to inlined sheet record
  if (lowerTag === "link" && rawAttrs) {
    const rel = (rawAttrs.rel ?? "").toLowerCase();
    const href = rawAttrs.href ? safeResolveUrl(rawAttrs.href, baseUrl) : "";
    if (rel.includes("stylesheet") && href) {
      const fetchedCss = fetchedStylesheets[href];
      if (fetchedCss && injectedSheets) {
        const nextId = 900000 + injectedSheets.length;
        injectedSheets.push({
          id: nextId,
          css: sanitizeCssStrict(fetchedCss, href, urlToHash),
          media: rawAttrs.media,
        });
      }
      // Drop the external <link rel="stylesheet"> so no outbound request can remain
      return null;
    }
  }

  let cleanAttrs: Record<string, string> | undefined;
  if (rawAttrs) {
    cleanAttrs = {};
    for (const [k, v] of Object.entries(rawAttrs)) {
      const lowerKey = k.toLowerCase();
      if (isForbiddenAttr(lowerKey)) continue;
      if (lowerTag === "meta" && isForbiddenMeta({ [k]: v })) continue;

      if (lowerTag === "iframe") {
        if (lowerKey === "src" || lowerKey === "srcdoc") continue;
        if (lowerKey === "sandbox") {
          cleanAttrs[k] = "allow-same-origin";
          continue;
        }
      }

      if (lowerKey === "style") {
        cleanAttrs[k] = sanitizeCssStrict(v, baseUrl, urlToHash);
        continue;
      }

      if (lowerKey === "srcset") {
        const rewritten = sanitizeSrcset(v, baseUrl, urlToHash);
        if (rewritten) cleanAttrs[k] = rewritten;
        continue;
      }

      if (CHECK_URI_ATTRS.has(lowerKey)) {
        if (isForbiddenUri(v)) continue;
        // Preserve hyperlink <a href="https://..."> per SCHEMA.md §2
        const preserveHttp = lowerKey === "href" && lowerTag === "a" && !nextInSvg;
        const isAssetAttr =
          ASSET_URI_ATTRS.has(lowerKey) ||
          (lowerKey === "href" && (nextInSvg || lowerTag === "image" || lowerTag === "use"));
        const rewritten = rewriteUrl(v, baseUrl, urlToHash, preserveHttp || !isAssetAttr);
        if (rewritten !== null && (rewritten !== "" || preserveHttp)) {
          cleanAttrs[k] = rewritten;
        }
        continue;
      }

      cleanAttrs[k] = v;
    }
    if (lowerTag === "iframe" && !cleanAttrs.sandbox) {
      cleanAttrs.sandbox = "allow-same-origin";
    }
    if (Object.keys(cleanAttrs).length === 0) cleanAttrs = undefined;
  }

  let cleanChildren: DomNode[] | undefined;
  if (rawChildren) {
    cleanChildren = [];
    for (const ch of rawChildren) {
      if (lowerTag === "style" && ch[1] === "#t") {
        const textNode = ch as [number, "#t", string];
        cleanChildren.push([textNode[0], "#t", sanitizeCssStrict(textNode[2], baseUrl, urlToHash)]);
      } else {
        const clean = sanitizeDomNode(
          ch,
          urlToHash,
          baseUrl,
          fetchedStylesheets,
          injectedSheets,
          nextInSvg,
        );
        if (clean) cleanChildren.push(clean);
      }
    }
    if (cleanChildren.length === 0) cleanChildren = undefined;
  }

  if (ns) return [id, tag, cleanAttrs, cleanChildren, ns];
  if (cleanChildren) return [id, tag, cleanAttrs, cleanChildren];
  if (cleanAttrs) return [id, tag, cleanAttrs];
  return [id, tag];
}

function sanitizeFrame(
  frame: FrameSnapshot,
  urlToHash: Map<string, string>,
  fetchedStylesheets: Record<string, string>,
): FrameSnapshot {
  const baseUrl = frame.url || undefined;
  const injectedSheets: StyleSheetRecord[] = [];
  const sheets = frame.sheets.map((s) => ({
    ...s,
    css: sanitizeCssStrict(s.css, baseUrl, urlToHash),
  }));
  const cleanTree = sanitizeDomNode(
    frame.tree,
    urlToHash,
    baseUrl,
    fetchedStylesheets,
    injectedSheets,
  ) ?? [0, "#doc", {}, []];

  // Append any CORS-fetched stylesheets converted from dropped <link rel="stylesheet">
  const mergedSheets = injectedSheets.length > 0 ? [...sheets, ...injectedSheets] : sheets;
  return {
    ...frame,
    sheets: mergedSheets,
    tree: cleanTree,
  };
}

function sanitizeEvent(
  ev: DcastEvent,
  urlToHash: Map<string, string>,
  baseUrl: string | undefined,
  fetchedStylesheets: Record<string, string>,
): DcastEvent | null {
  const [t, code, payload] = ev;
  switch (code) {
    case "kf": {
      const kf = payload as KfPayload;
      return [t, "kf", { epoch: kf.epoch, frame: sanitizeFrame(kf.frame, urlToHash, fetchedStylesheets) }];
    }
    case "mut": {
      const m = payload as MutPayload;
      const next: MutPayload = { epoch: m.epoch };
      if (m.add) {
        const cleanAdd: NonNullable<MutPayload["add"]> = [];
        for (const entry of m.add) {
          const cleanNode = sanitizeDomNode(entry.n, urlToHash, baseUrl, fetchedStylesheets);
          if (cleanNode) {
            cleanAdd.push({ p: entry.p, prev: entry.prev, n: cleanNode });
          }
        }
        if (cleanAdd.length > 0) next.add = cleanAdd;
      }
      if (m.rem && m.rem.length > 0) next.rem = [...m.rem];
      if (m.txt && m.txt.length > 0) next.txt = m.txt.map(([id, text]) => [id, text]);
      if (m.attr && m.attr.length > 0) {
        const cleanAttr: Array<[number, string, string | null]> = [];
        for (const [id, name, val] of m.attr) {
          const lower = name.toLowerCase();
          if (isForbiddenAttr(lower)) continue;
          if (val === null) {
            cleanAttr.push([id, name, null]);
            continue;
          }
          if (lower === "style") {
            cleanAttr.push([id, name, sanitizeCssStrict(val, baseUrl, urlToHash)]);
          } else if (lower === "srcset") {
            cleanAttr.push([id, name, sanitizeSrcset(val, baseUrl, urlToHash)]);
          } else if (CHECK_URI_ATTRS.has(lower)) {
            if (isForbiddenUri(val)) continue;
            const preserveHttp = lower === "href";
            const rewritten = rewriteUrl(val, baseUrl, urlToHash, preserveHttp);
            if (rewritten !== null) cleanAttr.push([id, name, rewritten]);
          } else {
            cleanAttr.push([id, name, val]);
          }
        }
        if (cleanAttr.length > 0) next.attr = cleanAttr;
      }
      if (m.top) next.top = [...m.top];
      if (!next.add && !next.rem && !next.txt && !next.attr && !next.top) return null;
      return [t, "mut", next];
    }
    case "css": {
      const c = payload as CssPayload;
      return [
        t,
        "css",
        {
          ...c,
          css: c.css !== undefined ? sanitizeCssStrict(c.css, baseUrl, urlToHash) : undefined,
          rule: c.rule !== undefined ? sanitizeCssStrict(c.rule, baseUrl, urlToHash) : undefined,
        },
      ];
    }
    case "can": {
      const c = payload as CanPayload;
      const cleanRef = c.asset.replace(/^dcast:\/\/a\//, "");
      const mapped = urlToHash.get(cleanRef) ?? urlToHash.get(c.asset) ?? cleanRef;
      return [t, "can", { ...c, asset: mapped }];
    }
    default:
      return ev;
  }
}

/**
 * Compress bytes with RFC 1952 gzip using native `CompressionStream('gzip')`.
 */
export async function gzipBytes(input: Uint8Array): Promise<Uint8Array> {
  if (typeof CompressionStream !== "undefined") {
    const stream = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(input);
        controller.close();
      },
    }).pipeThrough(
      new CompressionStream("gzip") as unknown as TransformStream<Uint8Array, Uint8Array>,
    );
    const ab = await new Response(stream).arrayBuffer();
    return new Uint8Array(ab);
  }
  throw new Error("CompressionStream('gzip') is not available in this runtime");
}

/**
 * Build an exact SCHEMA.md §1 `.dcast` v1 binary container.
 * Enforces URL rewriting to `dcast://a/<hash>`, SCHEMA.md §5 sanitization,
 * deterministic asset pack offsets, audio track attachment, and exact flags.
 */
export async function packDcast(input: PackDcastInput): Promise<Uint8Array> {
  const urlToHash = new Map<string, string>();
  if (input.urlMap) {
    for (const [k, v] of Object.entries(input.urlMap)) {
      urlToHash.set(k, v);
    }
  }

  // Deduplicate assets by hash & build contiguous raw binary asset pack
  const assetEntries: Record<string, AssetEntry> = {};
  const packSlices: Uint8Array[] = [];
  let packOffset = 0;

  const addAssetToPack = (asset: RawAssetInput): string => {
    if (assetEntries[asset.hash]) return asset.hash;
    const entry: AssetEntry = {
      off: packOffset,
      len: asset.bytes.byteLength,
      mime: asset.mime || "application/octet-stream",
    };
    if (!input.stripProvenance && asset.origUrl) {
      entry.origUrl = asset.origUrl;
    }
    assetEntries[asset.hash] = entry;
    packSlices.push(asset.bytes);
    packOffset += asset.bytes.byteLength;
    if (asset.origUrl) {
      urlToHash.set(asset.origUrl, asset.hash);
    }
    return asset.hash;
  };

  for (const asset of input.assets) {
    addAssetToPack(asset);
  }

  // Attach optional audio tracks
  const audioTracks: AudioTrack[] = [];
  if (input.audio && input.audio.length > 0) {
    for (const track of input.audio) {
      if (track.bytes.byteLength === 0) continue;
      const hash = addAssetToPack({
        hash: track.hash,
        mime: track.mime,
        bytes: track.bytes,
      });
      audioTracks.push({
        id: track.id,
        asset: hash,
        startMs: Math.max(0, Math.round(track.startMs)),
        offsetMs: track.offsetMs,
        gain: track.gain ?? 1.0,
        kind: track.kind,
      });
    }
  }

  const fetchedStylesheets = input.fetchedStylesheets ?? {};
  const sortedEvents = [...input.events].sort((a, b) => a[0] - b[0]);

  let currentBaseUrl = input.meta.url || undefined;
  let hasTrace = Boolean(input.trace);
  const cleanEvents: DcastEvent[] = [];

  for (const ev of sortedEvents) {
    if (ev[1] === "nav") {
      currentBaseUrl = ev[2].url || currentBaseUrl;
    } else if (ev[1] === "kf") {
      currentBaseUrl = ev[2].frame.url || currentBaseUrl;
    } else if (ev[1] === "log" || ev[1] === "net") {
      hasTrace = true;
    }
    const sanitized = sanitizeEvent(ev, urlToHash, currentBaseUrl, fetchedStylesheets);
    if (sanitized) cleanEvents.push(sanitized);
  }

  const durationMs =
    input.meta.durationMs > 0
      ? input.meta.durationMs
      : cleanEvents.length > 0
        ? cleanEvents[cleanEvents.length - 1][0]
        : 0;

  const doc: DcastDocument = {
    v: 1,
    meta: {
      ...input.meta,
      durationMs,
    },
    assets: assetEntries,
    ...(audioTracks.length > 0 ? { audio: audioTracks } : {}),
    events: cleanEvents,
  };

  let flags = FLAG_SANITIZED;
  if (audioTracks.length > 0) flags |= FLAG_HAS_AUDIO;
  if (hasTrace) flags |= FLAG_HAS_TRACE;

  const jsonBytes = new TextEncoder().encode(JSON.stringify(doc));
  const gzBytes = await gzipBytes(jsonBytes);

  const totalLen = 16 + gzBytes.byteLength + packOffset;
  const out = new Uint8Array(totalLen);
  const view = new DataView(out.buffer, out.byteOffset, out.byteLength);

  // 16-byte little-endian header per SCHEMA.md §1
  out.set(DCAST_MAGIC, 0);
  view.setUint32(8, gzBytes.byteLength, true);
  view.setUint32(12, flags, true);
  out.set(gzBytes, 16);

  let writePos = 16 + gzBytes.byteLength;
  for (const slice of packSlices) {
    out.set(slice, writePos);
    writePos += slice.byteLength;
  }

  return out;
}

/**
 * Non-destructively trim a DcastDocument to [startMs, endMs], rebasing timestamps to 0.
 * Preserves the latest keyframe at or before startMs so the trimmed recording starts cleanly.
 */
export function trimDcastDocument(
  doc: DcastDocument,
  startMs: number,
  endMs: number,
): DcastDocument {
  const maxDur =
    doc.meta.durationMs > 0
      ? doc.meta.durationMs
      : doc.events.length > 0
        ? doc.events[doc.events.length - 1][0]
        : 0;
  const lo = Math.max(0, Math.min(startMs, maxDur));
  const hi = Math.max(lo, Math.min(endMs, maxDur));

  const events: DcastEvent[] = [];
  let anchorKf: DcastEvent | null = null;
  for (const ev of doc.events) {
    if (ev[0] <= lo && ev[1] === "kf") {
      anchorKf = ev;
    }
  }
  if (anchorKf && anchorKf[0] < lo) {
    events.push([0, "kf", anchorKf[2]]);
    // Also replay mutations between anchorKf and lo? Keep fast & exact: if there are
    // events in (anchorKf.t, lo] keep them at t=0 so visual state matches startMs.
    for (const ev of doc.events) {
      if (ev[0] > anchorKf[0] && ev[0] < lo) {
        if (ev[1] === "mut" || ev[1] === "css" || ev[1] === "inp" || ev[1] === "scr" || ev[1] === "can") {
          events.push([0, ev[1], ev[2]] as DcastEvent);
        }
      }
    }
  }

  for (const ev of doc.events) {
    if (ev[0] >= lo && ev[0] <= hi) {
      events.push([Math.max(0, ev[0] - lo), ev[1], ev[2]] as DcastEvent);
    }
  }

  const audio = doc.audio
    ?.map((track) => {
      const trackStart = track.startMs;
      if (trackStart > hi) return null;
      if (trackStart >= lo) {
        return { ...track, startMs: trackStart - lo };
      }
      const skipMs = lo - trackStart;
      return {
        ...track,
        startMs: 0,
        offsetMs: (track.offsetMs ?? 0) + skipMs,
      };
    })
    .filter((t): t is AudioTrack => t !== null);

  const pages = doc.meta.pages
    .filter((p) => p.t <= hi)
    .map((p) => ({ ...p, t: Math.max(0, p.t - lo) }));

  const markers = doc.meta.markers
    ?.filter((m) => m.t >= lo && m.t <= hi)
    .map((m) => ({ ...m, t: m.t - lo }));

  return {
    ...doc,
    meta: {
      ...doc.meta,
      durationMs: Math.max(0, hi - lo),
      pages,
      ...(markers ? { markers } : {}),
    },
    ...(audio && audio.length > 0 ? { audio } : {}),
    events,
  };
}

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

/**
 * Produce a zero-network standalone HTML bundle embedding `@domcast/player`'s
 * `player.min.js` and the base64-encoded `.dcast` v1 recording.
 */
export function assembleStandaloneHtml(
  dcastBytes: Uint8Array,
  playerMinJs: string,
  title = "domcast recording",
): string {
  const safePlayerJs = playerMinJs.replace(/<\/script/gi, "<\\/script");
  const dcastB64 = uint8ToBase64(dcastBytes);
  const safeTitle = escapeHtml(title || "domcast recording");

  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>${safeTitle}</title>
<style>
  *,*::before,*::after{box-sizing:border-box}
  html,body{margin:0;height:100%;background:#0b0d12;color:#e8ecf3;font:13px/1.4 ui-sans-serif,system-ui,-apple-system,sans-serif}
  .shell{display:flex;flex-direction:column;height:100vh}
  .stage{flex:1;min-height:0;position:relative;background:#090b0f}
  .bar{display:flex;align-items:center;gap:10px;padding:10px 14px;background:#121620;border-top:1px solid #242a38}
  button{height:30px;padding:0 10px;border:1px solid #2e3547;border-radius:6px;background:#191e2b;color:#eef2f8;font:inherit;cursor:pointer}
  button:hover{background:#232a3c}
  button[aria-pressed="true"]{background:#1d3b66;border-color:#3b82f6;color:#bfdbfe}
  input[type=range]{flex:1;accent-color:#60a5fa;cursor:pointer}
  .time{font-variant-numeric:tabular-nums;color:#9aa4b8;min-width:92px;text-align:right}
  .title{font-weight:600;color:#d6dce8;max-width:240px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
</style>
</head>
<body>
<div class="shell">
  <div id="dc-stage" class="stage"></div>
  <div class="bar">
    <button id="dc-play" type="button">Play</button>
    <input id="dc-scrub" type="range" min="0" max="0" step="10" value="0" aria-label="Seek timeline">
    <span id="dc-time" class="time">0:00 / 0:00</span>
    <button id="dc-copy" type="button" aria-pressed="false">Copy Text</button>
    <span class="title">${safeTitle}</span>
  </div>
</div>
<script>${safePlayerJs}</script>
<script>
(function(){
  var b64 = "${dcastB64}";
  var bin = atob(b64);
  var bytes = new Uint8Array(bin.length);
  for (var i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  var fmt = function(ms){ var s = Math.max(0, Math.floor(ms/1000)); var m = Math.floor(s/60); var r = s%60; return m + ":" + (r < 10 ? "0" : "") + r; };
  var stage = document.getElementById("dc-stage");
  var playBtn = document.getElementById("dc-play");
  var scrub = document.getElementById("dc-scrub");
  var timeEl = document.getElementById("dc-time");
  var copyBtn = document.getElementById("dc-copy");
  window.domcast.createPlayer(stage, { src: bytes, fit: "contain" }).then(function(player){
    var meta = player.meta();
    var playing = false;
    var copyMode = false;
    scrub.max = String(meta.durationMs);
    timeEl.textContent = "0:00 / " + fmt(meta.durationMs);
    playBtn.addEventListener("click", function(){ if (playing) player.pause(); else player.play(); });
    scrub.addEventListener("input", function(){ player.seek(Number(scrub.value)); });
    copyBtn.addEventListener("click", function(){
      copyMode = !copyMode;
      if (copyMode && playing) player.pause();
      player.setCopyMode(copyMode);
      copyBtn.setAttribute("aria-pressed", String(copyMode));
    });
    player.on("time", function(e){
      scrub.max = String(e.durationMs);
      scrub.value = String(Math.round(e.ms));
      timeEl.textContent = fmt(e.ms) + " / " + fmt(e.durationMs);
    });
    player.on("state", function(e){
      playing = e.playing;
      playBtn.textContent = playing ? "Pause" : "Play";
    });
  });
})();
</script>
</body>
</html>`;
}
