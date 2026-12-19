import type { DcastDocument, DecodedDcast, PlayerSource } from "./types";

/** 8-byte `.dcast` v1 magic header: "DCAST\x01\x00\x00" */
export const DCAST_MAGIC = new Uint8Array([
  0x44, 0x43, 0x41, 0x53, 0x54, 0x01, 0x00, 0x00,
]);

export const FLAG_HAS_AUDIO = 0x01;
export const FLAG_HAS_TRACE = 0x02;
export const FLAG_SANITIZED = 0x04;

const HEADER_SIZE = 16;

function isDcastDocument(src: unknown): src is DcastDocument {
  return (
    typeof src === "object" &&
    src !== null &&
    !(src instanceof ArrayBuffer) &&
    !(src instanceof Uint8Array) &&
    !(typeof Blob !== "undefined" && src instanceof Blob) &&
    !(src instanceof URL) &&
    (src as DcastDocument).v === 1 &&
    Array.isArray((src as DcastDocument).events)
  );
}

function assertValidDoc(doc: unknown): asserts doc is DcastDocument {
  if (!isDcastDocument(doc)) {
    throw new Error("Invalid .dcast document payload: expected v=1 with events array");
  }
  if (!doc.meta || typeof doc.meta !== "object") {
    throw new Error("Invalid .dcast document payload: missing meta");
  }
  if (!doc.assets || typeof doc.assets !== "object") {
    throw new Error("Invalid .dcast document payload: missing assets table");
  }
}

/** Default inflate cap for the JSON section (SCHEMA.md §1): 512 MiB. */
export const MAX_JSON_BYTES = 512 * 1024 * 1024;
/** The JSON section may inflate to at most this multiple of its compressed size (real recordings: < 10×). */
export const MAX_INFLATE_RATIO = 64;

/**
 * Inflate the gzip JSON section with a hard bound. The gzip trailer declares the uncompressed size
 * (ISIZE); it must fit `min(maxBytes, 64 × compressed)`, and inflation stops as soon as it
 * produces more than it declared, so a bomb fails before it allocates.
 */
async function gunzipToText(gzBytes: Uint8Array, maxBytes = MAX_JSON_BYTES): Promise<string> {
  if (typeof DecompressionStream === "undefined") {
    throw new Error("DecompressionStream('gzip') is required to decode .dcast files");
  }
  const n = gzBytes.byteLength;
  const declared = n < 18 ? -1 : new DataView(gzBytes.buffer, gzBytes.byteOffset + n - 4, 4).getUint32(0, true);
  const limit = Math.min(maxBytes, MAX_INFLATE_RATIO * n);
  if (declared < 0 || declared > limit) {
    throw new Error(`INVALID_DCAST: JSON declares ${declared} B, limit ${limit} B`);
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
    if (len + value.byteLength > declared) {
      reader.cancel().catch(() => {});
      throw new Error(`INVALID_DCAST: JSON size != declared ${declared} B`);
    }
    out.set(value, len);
    len += value.byteLength;
  }
  if (len !== declared) throw new Error(`INVALID_DCAST: JSON size != declared ${declared} B`);
  return new TextDecoder().decode(out);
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
  const bytes =
    input instanceof Uint8Array
      ? input
      : new Uint8Array(input);

  if (bytes.byteLength < HEADER_SIZE) {
    throw new Error(`Invalid .dcast buffer: truncated header (${bytes.byteLength} bytes)`);
  }

  for (let i = 0; i < 8; i++) {
    if (bytes[i] !== DCAST_MAGIC[i]) {
      throw new Error("Invalid .dcast magic/version header: expected DCAST\\x01\\x00\\x00");
    }
  }

  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const metaLen = view.getUint32(8, true);
  const flags = view.getUint32(12, true);

  if (HEADER_SIZE + metaLen > bytes.byteLength) {
    throw new Error(
      `Invalid .dcast buffer: meta_len (${metaLen}) exceeds payload size (${bytes.byteLength - HEADER_SIZE})`,
    );
  }

  const gzSlice = bytes.subarray(HEADER_SIZE, HEADER_SIZE + metaLen);
  const jsonText = await gunzipToText(gzSlice, maxBytes);
  const doc: unknown = JSON.parse(jsonText);
  assertValidDoc(doc);

  const assetPack = bytes.subarray(HEADER_SIZE + metaLen);
  const assetUrls = new Map<string, string>();
  const revokeList: string[] = [];

  for (const [hash, entry] of Object.entries(doc.assets)) {
    if (
      !entry ||
      entry.off < 0 ||
      entry.len < 0 ||
      entry.off + entry.len > assetPack.byteLength
    ) {
      for (const url of revokeList) URL.revokeObjectURL(url);
      throw new Error(`Invalid .dcast asset bounds for "${hash}"`);
    }
    const slice = assetPack.subarray(entry.off, entry.off + entry.len);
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
    dispose() {
      if (disposed) return;
      disposed = true;
      for (const url of revokeList) URL.revokeObjectURL(url);
      revokeList.length = 0;
      assetUrls.clear();
    },
  };
}

async function readBlob(blob: Blob): Promise<ArrayBuffer> {
  if (typeof blob.arrayBuffer === "function") return blob.arrayBuffer();
  return new Promise<ArrayBuffer>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as ArrayBuffer);
    reader.onerror = () => reject(reader.error ?? new Error("Failed to read Blob"));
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
