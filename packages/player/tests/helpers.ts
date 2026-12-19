import { gzipSync } from "node:zlib";
import { DCAST_MAGIC, FLAG_SANITIZED } from "../src/decode";
import type { DcastDocument, FrameSnapshot } from "../src/types";

/** Encode a DcastDocument + optional raw asset bytes into a real `.dcast` v1 binary buffer. */
export function encodeDcast(
  doc: DcastDocument,
  assetBuffers: Record<string, Uint8Array> = {},
  flags: number = FLAG_SANITIZED,
): Uint8Array {
  const assets: DcastDocument["assets"] = { ...doc.assets };
  const chunks: Uint8Array[] = [];
  let off = 0;

  for (const [hash, bytes] of Object.entries(assetBuffers)) {
    const existing = assets[hash];
    assets[hash] = {
      off,
      len: bytes.byteLength,
      mime: existing?.mime || "application/octet-stream",
      ...(existing?.enc ? { enc: existing.enc } : {}),
    };
    chunks.push(bytes);
    off += bytes.byteLength;
  }

  const fullDoc: DcastDocument = { ...doc, assets };
  const jsonBytes = Buffer.from(JSON.stringify(fullDoc), "utf8");
  const gzPayload = gzipSync(jsonBytes);

  const totalLen = 16 + gzPayload.byteLength + off;
  const out = new Uint8Array(totalLen);
  out.set(DCAST_MAGIC, 0);
  const view = new DataView(out.buffer);
  view.setUint32(8, gzPayload.byteLength, true);
  view.setUint32(12, flags, true);
  out.set(gzPayload, 16);

  let cursor = 16 + gzPayload.byteLength;
  for (const chunk of chunks) {
    out.set(chunk, cursor);
    cursor += chunk.byteLength;
  }

  return out;
}

/** Build a clean minimal FrameSnapshot for tests. */
export function makeFrame(overrides: Partial<FrameSnapshot> = {}): FrameSnapshot {
  return {
    url: "https://example.test/",
    title: "Test Page",
    vp: { w: 1000, h: 500, dpr: 2 },
    colorScheme: "light",
    scroll: [0, 0],
    sheets: [
      { id: 1, css: "body { font-family: sans-serif; color: #111; }" },
    ],
    tree: [
      0,
      "#doc",
      {},
      [
        [1, "#d", "html"],
        [
          2,
          "html",
          { lang: "en" },
          [
            [3, "head", {}, []],
            [
              4,
              "body",
              {},
              [
                [
                  5,
                  "div",
                  { id: "app" },
                  [
                    [6, "h1", { id: "title" }, [[7, "#t", "Hello World"]]],
                    [8, "button", { id: "cta" }, [[9, "#t", "Deploy"]]],
                  ],
                ],
              ],
            ],
          ],
        ],
      ],
    ],
    ...overrides,
  };
}

export function makeDoc(overrides: Partial<DcastDocument> = {}): DcastDocument {
  return {
    v: 1,
    meta: {
      createdAt: "2026-12-21T00:00:00.000Z",
      generator: "domcast/1.0.0",
      title: "Demo Recording",
      url: "https://example.test/",
      viewport: { w: 1000, h: 500, dpr: 2 },
      colorScheme: "light",
      durationMs: 5000,
      pages: [{ t: 0, url: "https://example.test/", title: "Test Page", epoch: 0 }],
    },
    assets: {},
    events: [[0, "kf", { epoch: 0, frame: makeFrame() }]],
    ...overrides,
  };
}

/** Ensure URL.createObjectURL & URL.revokeObjectURL exist in jsdom tests. */
export function installBlobUrlMocks() {
  const created = new Map<string, Blob>();
  const revoked: string[] = [];
  let seq = 0;

  const origCreate = URL.createObjectURL;
  const origRevoke = URL.revokeObjectURL;

  URL.createObjectURL = (blob: Blob | MediaSource): string => {
    const url = `blob:mock-${++seq}`;
    created.set(url, blob as Blob);
    return url;
  };
  URL.revokeObjectURL = (url: string): void => {
    revoked.push(url);
    created.delete(url);
  };

  return {
    created,
    revoked,
    restore() {
      URL.createObjectURL = origCreate;
      URL.revokeObjectURL = origRevoke;
    },
  };
}
