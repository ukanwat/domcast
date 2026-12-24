import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { constants, deflateRawSync, gzipSync } from "node:zlib";
import { decodeDcastBuffer } from "../src/decode";
import type { AssetEntry } from "../src/types";
import { encodeDcast, installBlobUrlMocks, makeDoc } from "./helpers";

// Malformed files fail fast and inflate a bounded number of bytes (SCHEMA.md §1, "Decode
// limits"). The fixtures are generated here; DecompressionStream is wrapped to count its output.

/** A gzip member of `mib` MiB of zeros (~1 KiB stored per MiB) whose trailer declares `isize`. */
function zeroBomb(mib: number, isize: number): Uint8Array {
  const block = deflateRawSync(new Uint8Array(1 << 20), { level: 9, finishFlush: constants.Z_FULL_FLUSH });
  const end = deflateRawSync(new Uint8Array(0));
  const out = new Uint8Array(10 + block.length * mib + end.length + 8);
  out.set([0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff]);
  for (let i = 0; i < mib; i++) out.set(block, 10 + i * block.length);
  out.set(end, 10 + mib * block.length);
  new DataView(out.buffer).setUint32(out.length - 4, isize, true); // CRC left 0: never reached
  return out;
}

/** A `.dcast` with the given asset table over the given pack. */
function file(assets: Record<string, AssetEntry>, pack: Uint8Array): Uint8Array {
  const head = encodeDcast(makeDoc({ assets }));
  const out = new Uint8Array(head.length + pack.length);
  out.set(head);
  out.set(pack, head.length);
  return out;
}

const gz = (off: number, len: number): AssetEntry => ({ off, len, mime: "image/svg+xml", enc: "gzip" });
const raw = (off: number, len: number): AssetEntry => ({ off, len, mime: "image/png" });

describe("decode bounds", () => {
  let blobMock: ReturnType<typeof installBlobUrlMocks>;
  const Real = globalThis.DecompressionStream;
  let inflated = 0;

  beforeEach(() => {
    blobMock = installBlobUrlMocks();
    inflated = 0;
    globalThis.DecompressionStream = function (format: CompressionFormat) {
      const d = new Real(format);
      const count = new TransformStream<Uint8Array, Uint8Array>({
        transform(c, ctl) {
          inflated += c.byteLength;
          ctl.enqueue(c);
        },
      });
      return { writable: d.writable, readable: d.readable.pipeThrough(count) };
    } as unknown as typeof DecompressionStream;
  });

  afterEach(() => {
    globalThis.DecompressionStream = Real;
    blobMock.restore();
  });

  /** Decodes, expecting `error`, within 2 s and 1 MiB of inflate. */
  async function reject(bytes: Uint8Array, error: RegExp, cap?: number): Promise<void> {
    const t = performance.now();
    await expect(decodeDcastBuffer(bytes, cap)).rejects.toThrow(error);
    expect(performance.now() - t).toBeLessThan(2000);
    expect(inflated).toBeLessThan(1 << 20);
  }

  it("rejects a 1 MiB gzip asset that inflates to 1 GiB before inflating it", async () => {
    const bomb = zeroBomb(1024, 2 ** 30);
    expect(bomb.length).toBeLessThan(1_100_000);
    await reject(file({ "0123456789abcdef": gz(0, bomb.length) }, bomb), /^INVALID_DCAST: asset declares 1073741824 B/);
  });

  // 64 KiB that gzip only ~4×: each entry alone is within 64× its stored size.
  let seed = 1;
  const text = new Uint8Array(64 << 10).map(() => "abcd".charCodeAt((seed = (seed * 1664525 + 1013904223) >>> 0) >>> 30));
  const blob = gzipSync(text);

  it("rejects 1,000 asset keys on the same bytes before inflating any", async () => {
    const table: Record<string, AssetEntry> = {};
    for (let i = 0; i < 1000; i++) table[i.toString(16).padStart(16, "0")] = gz(0, blob.length);
    await reject(file(table, blob), /^ASSET_RANGE_OVERLAP/);

    // A partial overlap of identity assets, too.
    await reject(file({ "000000000000000a": raw(0, 10), "000000000000000b": raw(5, 10) }, new Uint8Array(20)), /^ASSET_RANGE_OVERLAP: "000000000000000b"/);
  });

  it("rejects assets that each fit 64× but together pass the file's inflate cap", async () => {
    const three = file({ "000000000000000a": gz(0, blob.length), "000000000000000b": gz(blob.length, blob.length), "000000000000000c": gz(2 * blob.length, blob.length) }, new Uint8Array([...blob, ...blob, ...blob]));
    await reject(three, /^INVALID_DCAST: asset declares 65536 B/, 2.5 * text.length + 4096);
    inflated = 0;
    const ok = await decodeDcastBuffer(three);
    expect(ok.assetUrls.size).toBe(3);
    expect(inflated).toBeGreaterThan(3 * text.length); // the meter counts
  });

  it("rejects ranges outside the pack", async () => {
    const pack = new Uint8Array(20);
    for (const [off, len] of [[15, 10], [21, 0], [-1, 5], [0, Number.MAX_SAFE_INTEGER]]) {
      await reject(file({ "0123456789abcdef": raw(off, len) }, pack), /^ASSET_OUT_OF_BOUNDS/);
    }
    // Adjacent ranges and an empty asset at a boundary are fine.
    const ok = await decodeDcastBuffer(file({ "000000000000000a": raw(0, 10), "000000000000000b": raw(10, 10), "000000000000000c": raw(10, 0) }, pack));
    expect(ok.assetUrls.size).toBe(3);
  });

  it("refuses a file that needs a must-understand feature it does not know, and decodes unknown event codes", async () => {
    const bytes = encodeDcast(makeDoc({ events: [[0, "zzz", { from: "the future" }]] as never }));
    const ok = await decodeDcastBuffer(bytes);
    expect(ok.doc.events[0][1]).toBe("zzz");
    new DataView(bytes.buffer, bytes.byteOffset).setUint32(12, 1 << 17, true);
    await reject(bytes, /^UNSUPPORTED_FEATURE/);
    new DataView(bytes.buffer, bytes.byteOffset).setUint32(12, 0x80010000, true);
    await reject(bytes, /^UNSUPPORTED_FEATURE/);
    // Optional (non must-understand) bits are not a reason to refuse.
    new DataView(bytes.buffer, bytes.byteOffset).setUint32(12, 1 << 15, true);
    await decodeDcastBuffer(bytes);
  });
});
