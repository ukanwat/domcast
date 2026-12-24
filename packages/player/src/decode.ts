import { decodeTimeline } from "./timeline";
import type { DcastDocument, DecodedDcast, PlayerSource } from "./types";

/** 8-byte `.dcast` v1 magic header: "DCAST\x01\x00\x00" */
export const DCAST_MAGIC = new Uint8Array([
  0x44, 0x43, 0x41, 0x53, 0x54, 0x01, 0x00, 0x00,
]);

export const FLAG_HAS_AUDIO = 0x01;
export const FLAG_HAS_TRACE = 0x02;
export const FLAG_SANITIZED = 0x04;
/** Must-understand: the JSON is stored in the structured timeline encoding (SCHEMA.md §1.1). */
export const FLAG_STRUCTURED = 0x10000;

const HEADER_SIZE = 16;

/** A parsed document: `v === 1` and an `events` array (bytes, Blobs and URLs have neither). */
function isDcastDocument(src: unknown): src is DcastDocument {
  return (src as DcastDocument | null)?.v === 1 && Array.isArray((src as DcastDocument).events);
}

function assertValidDoc(doc: unknown): asserts doc is DcastDocument {
  if (!isDcastDocument(doc) || typeof doc.meta !== "object" || typeof doc.assets !== "object" || !doc.meta || !doc.assets) {
    throw new Error("INVALID_DCAST: not a v1 document");
  }
}

/** Default inflate cap for a whole file (SCHEMA.md §1): the JSON and every gzip asset together, 512 MiB. */
export const MAX_JSON_BYTES = 512 * 1024 * 1024;
/** A gzip member may inflate to at most this multiple of its compressed size (real recordings: < 10×). */
export const MAX_INFLATE_RATIO = 64;
/** Structured JSON may be at most this multiple of its stored section: a still page restates its keyframe in a few bytes. */
export const MAX_TIMELINE_RATIO = 1024;

/** Decodes an asset's stored bytes by its `enc` (absent: identity), with the same bound as the JSON. */
export async function decodeAssetBytes(bytes: Uint8Array, enc: string | undefined, maxBytes = MAX_JSON_BYTES): Promise<Uint8Array> {
  if (!enc) return bytes;
  if (enc !== "gzip") throw new Error(`Unknown asset encoding "${enc}"`);
  return gunzip(bytes, maxBytes, "asset");
}

/**
 * Inflate a gzip member with a hard bound. The gzip trailer declares the uncompressed size
 * (ISIZE); it must fit `min(maxBytes, 64 × compressed)`, and inflation stops as soon as it
 * produces more than it declared, so a bomb fails before it allocates.
 */
async function gunzip(gzBytes: Uint8Array, maxBytes: number, what: string): Promise<Uint8Array> {
  const n = gzBytes.byteLength;
  const declared = n < 18 ? -1 : new DataView(gzBytes.buffer, gzBytes.byteOffset + n - 4, 4).getUint32(0, true);
  const limit = Math.min(maxBytes, MAX_INFLATE_RATIO * n);
  if (declared < 0 || declared > limit) {
    throw new Error(`INVALID_DCAST: ${what} declares ${declared} B, limit ${limit} B`);
  }
  const out = new Uint8Array(declared);
  let len = 0;
  const reader = new ReadableStream<Uint8Array>({
    start(c) {
      c.enqueue(gzBytes);
      c.close();
    },
  })
    .pipeThrough(new DecompressionStream("gzip") as unknown as TransformStream<Uint8Array, Uint8Array>)
    .getReader();
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    // More than declared: stop at once (the check below rejects it).
    if (len + value.byteLength > declared) {
      reader.cancel().catch(() => {});
      len = -1;
      break;
    }
    out.set(value, len);
    len += value.byteLength;
  }
  if (len !== declared) throw new Error(`INVALID_DCAST: ${what} size != declared ${declared} B`);
  return out;
}

/** The document's JSON text, exactly as written, whichever way the file stores it; the header flags, the asset pack, and what is left of the inflate budget. */
export async function readSection(
  bytes: Uint8Array,
  maxBytes = MAX_JSON_BYTES,
): Promise<{ json: string; flags: number; pack: Uint8Array; left: number }> {
  if (bytes.byteLength < HEADER_SIZE) {
    throw new Error(`INVALID_DCAST: truncated header (${bytes.byteLength} B)`);
  }

  for (let i = 0; i < 8; i++) {
    if (bytes[i] !== DCAST_MAGIC[i]) {
      throw new Error("INVALID_DCAST: bad magic");
    }
  }

  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const metaLen = view.getUint32(8, true);
  const flags = view.getUint32(12, true);
  // Bits 16..31 are must-understand features (SCHEMA.md §1); this version knows the first.
  if (flags >>> 17) throw new Error("UNSUPPORTED_FEATURE: needs a newer player");

  if (HEADER_SIZE + metaLen > bytes.byteLength) {
    throw new Error(`INVALID_DCAST: meta_len ${metaLen} B past the end`);
  }

  const gzSlice = bytes.subarray(HEADER_SIZE, HEADER_SIZE + metaLen);
  // One inflate budget for the whole file: the JSON, then each gzip asset (SCHEMA.md §1).
  let budget = maxBytes;
  const section = await gunzip(gzSlice, budget, "JSON");
  budget -= section.byteLength;
  let json: string;
  if (flags & FLAG_STRUCTURED) {
    json = decodeTimeline(section, Math.min(budget, MAX_TIMELINE_RATIO * metaLen));
    budget -= json.length;
  } else json = new TextDecoder().decode(section);
  return { json, flags, pack: bytes.subarray(HEADER_SIZE + metaLen), left: budget };
}

/**
 * Decode a `.dcast` v1 binary buffer (`ArrayBuffer` or `Uint8Array`) or accept an
 * already-parsed `DcastDocument`. Asset slices are zero-copy `subarray()` views
 * wrapped in `Blob` + `URL.createObjectURL`, revoked via `dispose()`.
 */
export async function decodeDcastBuffer(
  input: ArrayBuffer | Uint8Array,
  maxBytes?: number,
): Promise<DecodedDcast> {
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);
  const { json, flags, pack: assetPack, left } = await readSection(bytes, maxBytes ?? MAX_JSON_BYTES);
  let budget = left;
  const doc: unknown = JSON.parse(json);
  assertValidDoc(doc);

  const assetUrls = new Map<string, string>();
  const cssTexts = new Map<string, string>();
  const revokeList: string[] = [];
  const utf8 = new TextDecoder();

  // Every asset lies in the pack and no two share bytes, checked before anything inflates.
  const table = Object.entries(doc.assets).sort((a, b) => a[1]?.off - b[1]?.off);
  let end = 0;
  for (const [hash, e] of table) {
    if (!(e?.off >= 0 && e.len >= 0 && e.off + e.len <= assetPack.byteLength)) throw new Error(`ASSET_OUT_OF_BOUNDS: "${hash}"`);
    if (e.len) {
      if (e.off < end) throw new Error(`ASSET_RANGE_OVERLAP: "${hash}"`);
      end = e.off + e.len;
    }
  }

  for (const [hash, entry] of table) {
    const slice = await decodeAssetBytes(assetPack.subarray(entry.off, entry.off + entry.len), entry.enc, budget);
    if (entry.enc) budget -= slice.byteLength;
    if (entry.mime?.startsWith("text/css")) cssTexts.set(hash, utf8.decode(slice));
    const blob = new Blob([slice as BlobPart], { type: entry.mime || "application/octet-stream" });
    const url = URL.createObjectURL(blob);
    assetUrls.set(hash, url);
    revokeList.push(url);
  }

  let disposed = false;
  return {
    doc,
    flags,
    assetUrls,
    cssTexts,
    dispose() {
      if (disposed) return;
      disposed = true;
      for (const url of revokeList) URL.revokeObjectURL(url);
      revokeList.length = 0;
      assetUrls.clear();
    },
  };
}

/** A Blob's bytes (jsdom's Blob has no arrayBuffer()). */
function readBlob(blob: Blob): Promise<ArrayBuffer> {
  return blob.arrayBuffer
    ? blob.arrayBuffer()
    : new Promise((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve(reader.result as ArrayBuffer);
        reader.onerror = () => reject(reader.error);
        reader.readAsArrayBuffer(blob);
      });
}

/**
 * Load and decode a `.dcast` source from URL string, `URL`, `Blob`,
 * `ArrayBuffer`, `Uint8Array`, or pre-parsed `DcastDocument`.
 */
export async function decodeDcast(src: PlayerSource, maxBytes?: number): Promise<DecodedDcast> {
  if (isDcastDocument(src)) {
    assertValidDoc(src);
    return {
      doc: src,
      flags: src.audio && src.audio.length > 0 ? FLAG_HAS_AUDIO : 0,
      assetUrls: new Map(),
      dispose() {
        /* no blob URLs allocated for pre-parsed document */
      },
    };
  }

  if (typeof src === "string" || src instanceof URL) {
    const res = await fetch(src);
    if (!res.ok) {
      throw new Error(`Failed to fetch .dcast source (${res.status} ${res.statusText})`);
    }
    return decodeDcastBuffer(await res.arrayBuffer(), maxBytes);
  }

  if (typeof Blob !== "undefined" && src instanceof Blob) {
    return decodeDcastBuffer(await readBlob(src), maxBytes);
  }

  if (src instanceof ArrayBuffer || src instanceof Uint8Array) {
    return decodeDcastBuffer(src, maxBytes);
  }

  throw new Error("Unsupported .dcast source type");
}
