import { createHash } from "node:crypto";
import { gzipSync } from "node:zlib";
import type {
  AssetEntry,
  DcastDocument,
  DcastEvent,
  DomNode,
  FrameSnapshot,
  StyleSheetRecord,
} from "@domcast/capture";

/** 8-byte `.dcast` v1 magic header: "DCAST\x01\x00\x00" */
export const DCAST_MAGIC = Buffer.from([
  0x44, 0x43, 0x41, 0x53, 0x54, 0x01, 0x00, 0x00,
]);

export const FLAG_HAS_AUDIO = 0x01;
export const FLAG_HAS_TRACE = 0x02;
export const FLAG_SANITIZED = 0x04;

export const FORBIDDEN_TAGS = new Set([
  "script",
  "noscript",
  "object",
  "embed",
  "applet",
  "base",
  "frame",
  "frameset",
]);

const URI_ATTRS = new Set([
  "href",
  "src",
  "xlink:href",
  "action",
  "formaction",
  "poster",
  "data",
]);

export interface StoredAsset {
  bytes: Uint8Array;
  mime: string;
  origUrl?: string;
}

export interface EncodeOptions {
  hasTrace?: boolean;
  sanitized?: boolean;
}

/** SHA-256 16-hex-char lowercase digest prefix per SCHEMA.md. */
export function hashAssetBytes(bytes: Uint8Array): string {
  return createHash("sha256").update(bytes).digest("hex").slice(0, 16);
}

function isForbiddenUri(value: string): boolean {
  const normalized = value.replace(/[\u0000-\u0020]+/g, "").toLowerCase();
  return (
    normalized.startsWith("javascript:") ||
    normalized.startsWith("vbscript:") ||
    normalized.startsWith("data:text/html")
  );
}

function isForbiddenMeta(attrs?: Record<string, string>): boolean {
  if (!attrs) return false;
  for (const [k, v] of Object.entries(attrs)) {
    if (k.toLowerCase() === "http-equiv") {
      const lower = v.trim().toLowerCase();
      if (lower === "refresh" || lower === "content-security-policy") {
        return true;
      }
    }
  }
  return false;
}

function sanitizeCssString(css: string): string {
  return css.replace(/url\(\s*(['"]?)([^'")]+)\1\s*\)/gi, (full, _q, raw) => {
    const trimmed = String(raw).trim();
    if (isForbiddenUri(trimmed)) return 'url("about:blank")';
    return full;
  });
}

function sanitizeAttrs(
  tag: string,
  attrs?: Record<string, string>,
): Record<string, string> | undefined {
  if (!attrs) return undefined;
  const lowerTag = tag.toLowerCase();
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(attrs)) {
    const lowerKey = k.toLowerCase();
    if (lowerKey.startsWith("on")) continue;
    if (lowerTag === "iframe" && lowerKey === "srcdoc") continue;
    if (URI_ATTRS.has(lowerKey) && isForbiddenUri(v)) continue;
    if (lowerKey === "style") {
      out[k] = sanitizeCssString(v);
      continue;
    }
    out[k] = v;
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

function sanitizeNode(node: DomNode): DomNode | null {
  const tag = node[1];
  if (tag === "#d" || tag === "#t" || tag === "#c") {
    return node;
  }
  if (tag === "#s") {
    const [id, , mode, sheets, children] = node as [
      number,
      "#s",
      "open" | "closed",
      number[]?,
      DomNode[]?,
    ];
    const cleanChildren = children
      ? children.map(sanitizeNode).filter((n): n is DomNode => n !== null)
      : undefined;
    return [id, "#s", mode, sheets, cleanChildren];
  }
  if (tag === "#f") {
    const [id, , frame] = node as [number, "#f", FrameSnapshot];
    return [id, "#f", sanitizeFrame(frame)];
  }

  const lowerTag = tag.toLowerCase();
  if (FORBIDDEN_TAGS.has(lowerTag)) return null;

  const [id, elTag, attrs, children, ns] = node as [
    number,
    string,
    Record<string, string>?,
    DomNode[]?,
    ("svg" | "math")?,
  ];
  if (lowerTag === "meta" && isForbiddenMeta(attrs)) return null;

  const cleanAttrs = sanitizeAttrs(elTag, attrs);
  const cleanChildren = children
    ? children.map(sanitizeNode).filter((n): n is DomNode => n !== null)
    : undefined;

  if (ns !== undefined) {
    return [id, elTag, cleanAttrs, cleanChildren, ns];
  }
  if (cleanChildren !== undefined) {
    return [id, elTag, cleanAttrs, cleanChildren];
  }
  if (cleanAttrs !== undefined) {
    return [id, elTag, cleanAttrs];
  }
  return [id, elTag];
}

function sanitizeSheets(sheets: StyleSheetRecord[]): StyleSheetRecord[] {
  return sheets.map((s) => ({
    ...s,
    css: sanitizeCssString(s.css),
  }));
}

function sanitizeFrame(frame: FrameSnapshot): FrameSnapshot {
  const cleanTree = sanitizeNode(frame.tree) ?? [0, "#doc", {}, []];
  return {
    ...frame,
    sheets: sanitizeSheets(frame.sheets),
    tree: cleanTree,
  };
}

/**
 * Enforce SCHEMA.md Section 5 sanitizer rules on a `DcastDocument` copy.
 */
export function sanitizeDocument(doc: DcastDocument): DcastDocument {
  const events: DcastEvent[] = doc.events.map((ev) => {
    const [t, code, payload] = ev;
    if (code === "kf") {
      return [t, "kf", { ...payload, frame: sanitizeFrame(payload.frame) }];
    }
    if (code === "mut") {
      const add = payload.add
        ? payload.add
            .map((entry) => {
              const clean = sanitizeNode(entry.n);
              return clean ? { ...entry, n: clean } : null;
            })
            .filter((e): e is NonNullable<typeof e> => e !== null)
        : undefined;
      const attr = payload.attr
        ? payload.attr.filter(([, name, val]) => {
            const lower = name.toLowerCase();
            if (lower.startsWith("on")) return false;
            if (lower === "srcdoc") return false;
            if (val !== null && URI_ATTRS.has(lower) && isForbiddenUri(val)) {
              return false;
            }
            return true;
          }).map(([id, name, val]): [number, string, string | null] => {
            if (val !== null && name.toLowerCase() === "style") {
              return [id, name, sanitizeCssString(val)];
            }
            return [id, name, val];
          })
        : undefined;
      return [
        t,
        "mut",
        {
          ...payload,
          ...(add !== undefined ? { add } : {}),
          ...(attr !== undefined ? { attr } : {}),
        },
      ];
    }
    if (code === "css") {
      return [
        t,
        "css",
        {
          ...payload,
          ...(payload.css !== undefined ? { css: sanitizeCssString(payload.css) } : {}),
          ...(payload.rule !== undefined ? { rule: sanitizeCssString(payload.rule) } : {}),
        },
      ];
    }
    return ev;
  });

  return {
    ...doc,
    events,
  };
}

/**
 * Build the `assets` offset/length table and raw concatenated binary asset pack.
 */
export function buildAssetTable(assetMap: Map<string, StoredAsset>): {
  entries: Record<string, AssetEntry>;
  chunks: Uint8Array[];
} {
  const entries: Record<string, AssetEntry> = {};
  const chunks: Uint8Array[] = [];
  let offset = 0;

  const hashes = Array.from(assetMap.keys()).sort();
  for (const hash of hashes) {
    const asset = assetMap.get(hash)!;
    const entry: AssetEntry = {
      off: offset,
      len: asset.bytes.byteLength,
      mime: asset.mime || "application/octet-stream",
    };
    if (asset.origUrl) entry.origUrl = asset.origUrl;
    entries[hash] = entry;
    chunks.push(asset.bytes);
    offset += asset.bytes.byteLength;
  }

  return { entries, chunks };
}

/**
 * Pack a `DcastDocument` and binary asset map into a SCHEMA.md v1 binary `.dcast` Buffer:
 *   [0..8]   magic "DCAST\x01\x00\x00"
 *   [8..12]  u32 LE meta_len (gzip byte length)
 *   [12..16] u32 LE flags (0x01 audio | 0x02 trace | 0x04 sanitized)
 *   [16..]   gzip(JSON(doc)) + raw binary asset pack
 */
export function encodeDcast(
  inputDoc: DcastDocument,
  assetMap: Map<string, StoredAsset>,
  opts: EncodeOptions = {},
): Buffer {
  const shouldSanitize = opts.sanitized !== false;
  const { entries, chunks } = buildAssetTable(assetMap);

  const prepared: DcastDocument = {
    ...(shouldSanitize ? sanitizeDocument(inputDoc) : inputDoc),
    v: 1,
    assets: entries,
  };

  let flags = 0;
  if (prepared.audio && prepared.audio.length > 0) {
    flags |= FLAG_HAS_AUDIO;
  }
  const hasTraceEvents = prepared.events.some(
    ([, code]) => code === "log" || code === "net",
  );
  if (opts.hasTrace || hasTraceEvents) {
    flags |= FLAG_HAS_TRACE;
  }
  if (shouldSanitize) {
    flags |= FLAG_SANITIZED;
  }

  const jsonBuf = Buffer.from(JSON.stringify(prepared), "utf8");
  const gzBuf = gzipSync(jsonBuf);

  const header = Buffer.allocUnsafe(16);
  DCAST_MAGIC.copy(header, 0);
  header.writeUInt32LE(gzBuf.byteLength, 8);
  header.writeUInt32LE(flags, 12);

  return Buffer.concat([
    header,
    gzBuf,
    ...chunks.map((c) => Buffer.from(c.buffer, c.byteOffset, c.byteLength)),
  ]);
}
