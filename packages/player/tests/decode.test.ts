import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  FLAG_HAS_AUDIO,
  FLAG_SANITIZED,
  decodeDcast,
  decodeDcastBuffer,
} from "../src/decode";
import { encodeDcast, installBlobUrlMocks, makeDoc } from "./helpers";

describe("decodeDcast / decodeDcastBuffer", () => {
  let blobMock: ReturnType<typeof installBlobUrlMocks>;

  beforeEach(() => {
    blobMock = installBlobUrlMocks();
  });

  afterEach(() => {
    blobMock.restore();
  });

  it("decodes a real gzipped .dcast v1 binary buffer with zero-copy asset slices", async () => {
    const imgBytes = new Uint8Array([0x52, 0x49, 0x46, 0x46, 0x01, 0x02, 0x03, 0x04]);
    const fontBytes = new Uint8Array([0x77, 0x4f, 0x46, 0x32, 0xaa, 0xbb]);

    const doc = makeDoc({
      assets: {
        deadbeef00000001: { off: 0, len: 0, mime: "image/webp" },
        deadbeef00000002: { off: 0, len: 0, mime: "font/woff2" },
      },
    });

    const binary = encodeDcast(
      doc,
      { deadbeef00000001: imgBytes, deadbeef00000002: fontBytes },
      FLAG_HAS_AUDIO | FLAG_SANITIZED,
    );

    const decoded = await decodeDcastBuffer(binary);
    expect(decoded.doc.v).toBe(1);
    expect(decoded.doc.meta.title).toBe("Demo Recording");
    expect(decoded.flags).toBe(FLAG_HAS_AUDIO | FLAG_SANITIZED);
    expect(decoded.assetUrls.size).toBe(2);

    const imgUrl = decoded.assetUrls.get("deadbeef00000001")!;
    const fontUrl = decoded.assetUrls.get("deadbeef00000002")!;
    expect(imgUrl).toMatch(/^blob:/);
    expect(fontUrl).toMatch(/^blob:/);

    const readBlobBytes = (b: Blob) =>
      new Promise<Uint8Array>((resolve, reject) => {
        const r = new FileReader();
        r.onload = () => resolve(new Uint8Array(r.result as ArrayBuffer));
        r.onerror = () => reject(r.error);
        r.readAsArrayBuffer(b);
      });

    const imgBlob = blobMock.created.get(imgUrl)!;
    const fontBlob = blobMock.created.get(fontUrl)!;
    expect(imgBlob.type).toBe("image/webp");
    expect(await readBlobBytes(imgBlob)).toEqual(imgBytes);
    expect(fontBlob.type).toBe("font/woff2");
    expect(await readBlobBytes(fontBlob)).toEqual(fontBytes);

    decoded.dispose();
    expect(blobMock.revoked).toEqual([imgUrl, fontUrl]);
    expect(decoded.assetUrls.size).toBe(0);
    // Double-dispose is safe and idempotent
    decoded.dispose();
    expect(blobMock.revoked.length).toBe(2);
  });

  it("handles Uint8Array views with non-zero byteOffset", async () => {
    const binary = encodeDcast(makeDoc());
    const padded = new Uint8Array(binary.byteLength + 13);
    padded.set(binary, 7);
    const slice = padded.subarray(7, 7 + binary.byteLength);
    expect(slice.byteOffset).toBe(7);

    const decoded = await decodeDcastBuffer(slice);
    expect(decoded.doc.v).toBe(1);
    expect(decoded.doc.events.length).toBe(1);
    decoded.dispose();
  });

  it("accepts ArrayBuffer, Blob, and pre-parsed DcastDocument", async () => {
    const doc = makeDoc();
    const binary = encodeDcast(doc);

    const fromAb = await decodeDcast(binary.buffer);
    expect(fromAb.doc.meta.title).toBe("Demo Recording");
    fromAb.dispose();

    const fromBlob = await decodeDcast(new Blob([binary as BlobPart]));
    expect(fromBlob.doc.v).toBe(1);
    fromBlob.dispose();

    const fromDoc = await decodeDcast(doc);
    expect(fromDoc.doc).toBe(doc);
    expect(fromDoc.assetUrls.size).toBe(0);
    fromDoc.dispose();
  });

  it("rejects bad magic header, truncated buffers, and out-of-bounds assets", async () => {
    await expect(decodeDcastBuffer(new Uint8Array([1, 2, 3]))).rejects.toThrow(/truncated/i);

    const badMagic = encodeDcast(makeDoc());
    badMagic[0] = 0x58; // 'X'
    await expect(decodeDcastBuffer(badMagic)).rejects.toThrow(/magic/i);

    const badMetaLen = encodeDcast(makeDoc());
    new DataView(badMetaLen.buffer).setUint32(8, 999999, true);
    await expect(decodeDcastBuffer(badMetaLen)).rejects.toThrow(/meta_len/i);

    const doc = makeDoc({
      assets: { bad: { off: 100, len: 50, mime: "image/png" } },
    });
    const badAsset = encodeDcast(doc);
    await expect(decodeDcastBuffer(badAsset)).rejects.toThrow(/bounds/i);
  });

  it("bounds inflation by the gzip trailer's declared size and the inflate limits", async () => {
    const binary = encodeDcast(makeDoc(), {}, 0);
    await expect(decodeDcastBuffer(binary, 10)).rejects.toThrow(/^INVALID_DCAST/);
    // A trailer that under-declares: inflation stops at the declared size (Node's stream may
    // itself reject the bad trailer first; Chrome is covered by tests/chrome/gzip-bomb.mjs).
    const lying = binary.slice();
    const metaLen = new DataView(lying.buffer).getUint32(8, true);
    new DataView(lying.buffer).setUint32(16 + metaLen - 4, 20, true);
    await expect(decodeDcastBuffer(lying)).rejects.toThrow();
    expect((await decodeDcastBuffer(binary)).doc.v).toBe(1);
  });
});
