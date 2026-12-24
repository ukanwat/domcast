import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { gzipSync } from "node:zlib";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { decodeDcastBuffer } from "../src/decode";
import { decodeTimeline } from "../src/timeline";
import { installBlobUrlMocks } from "./helpers";

// The structured timeline encoding (SCHEMA.md §1.1). The Rust encoder wrote the cases
// (crates/domcast-format/tests/timeline.rs); packages/core's tests cover whole recordings.
const cases: { json: string; columns: string }[] = JSON.parse(
  readFileSync(resolve(__dirname, "../../../crates/domcast-format/tests/fixtures/timeline-cases.json"), "utf8"),
);
const hex = (s: string) => new Uint8Array(Buffer.from(s, "hex"));

const varint = (v: number): number[] => {
  const out = [];
  while (v > 127) {
    out.push((v % 128) | 128);
    v = Math.floor(v / 128);
  }
  return [...out, v];
};
const columns = (size: number, ...cols: number[][]) =>
  new Uint8Array([...varint(size), ...varint(cols.length), ...cols.flatMap((c) => varint(c.length)), ...cols.flat()]);

describe("structured timeline", () => {
  it("decodes what the Rust encoder wrote to the same JSON", () => {
    expect(cases.length).toBeGreaterThan(10);
    for (const c of cases) expect(decodeTimeline(hex(c.columns), 1e6)).toBe(c.json);
  });

  it("fails cleanly on malformed columns", () => {
    const huge = varint(2 ** 50);
    expect(decodeTimeline(columns(4, [], [], [0]), 4)).toBe("null");
    for (const b of [
      columns(5, [], [], [0]), // over the caller's limit of 4
      columns(3, [], [], [0]), // over the declared size
      columns(4, [], [], [6], huge),
      columns(4, [], [], [15], huge),
      columns(4, [], [], [3], [9]),
      columns(4, [], [], [7], [0], [0]),
      columns(4, [], [], [7], [5], [0]),
      columns(4, [], [], [40]),
      columns(4, [97], [], [4]),
      columns(4, [], [], [8], new Array(12).fill(255)),
      columns(4, [], []),
      columns(4, []),
      new Uint8Array(0),
    ])
      expect(() => decodeTimeline(b, 4)).toThrow(/^INVALID_DCAST/);
    // Every prefix of a real one fails, and no changed byte gives more than was declared.
    const good = hex(cases[cases.length - 1].columns);
    for (let i = 0; i < good.length; i++) {
      expect(() => decodeTimeline(good.subarray(0, i), 1e6)).toThrow();
      for (const x of [0, 1, 127, 128, 255]) {
        const b = good.slice();
        b[i] = x;
        try {
          expect(decodeTimeline(b, 1 << 16).length).toBeLessThanOrEqual(1 << 16);
        } catch (e) {
          expect(String(e)).toMatch(/INVALID_DCAST/);
        }
      }
    }
  });

  it("bounds nodes that repeat each other: 40 doublings fail at the declared size", () => {
    // Node i is `[i,"a",[node i-1, node i-1]]`: the second is a copy, so the text doubles each time.
    // Heads: 1 = "a" with children, 2 = "a" with none.
    const nested = (n: number, size: number) => {
    const h: number[] = [], id: number[] = [], len: number[] = [], kids: number[] = [], s: number[] = [];
    const zz = (v: number) => varint(v < 0 ? -2 * v - 1 : 2 * v);
    let last = 0;
    const put = (i: number, first: boolean) => {
      h.push(i ? 1 : 2);
      id.push(...zz(i + 1 - last - 1));
      last = i + 1;
      if (first && i === n) s.push(0), len.push(1, 1);
      if (!i) return s.push(3), len.push(0);
      kids.push(2);
      put(i - 1, first);
      h.push(0);
      id.push(...zz(i - last - 1));
      last = 1;
    };
    put(n, true);
    // Columns in order of first use: text, hash, the root's kind, head, id, name index, name counts, child counts.
    return decodeTimeline(columns(size, [97, 0], [], [7], h, id, s, len, kids), size);
    };
    const four = '[4,"a",[[3,"a",[[2,"a",[[1,"a"],[1,"a"]]],[2,"a",[[1,"a"],[1,"a"]]]]],[3,"a",[[2,"a",[[1,"a"],[1,"a"]]],[2,"a",[[1,"a"],[1,"a"]]]]]]]';
    expect(nested(3, four.length)).toBe(four);
    expect(() => nested(40, 1 << 20)).toThrow(/^INVALID_DCAST/);
  });

  describe("in a file", () => {
    let mock: ReturnType<typeof installBlobUrlMocks>;
    beforeEach(() => void (mock = installBlobUrlMocks()));
    afterEach(() => mock.restore());

    it("limits the JSON to 1,024 times the stored section", async () => {
      const file = (size: number) => {
        const gz = gzipSync(columns(size, [], [], [0]));
        const head = Buffer.alloc(16);
        head.write("DCAST\x01\0\0", "latin1");
        head.writeUInt32LE(gz.length, 8);
        head.writeUInt32LE(0x10004, 12);
        return new Uint8Array(Buffer.concat([head, gz]));
      };
      await expect(decodeDcastBuffer(file(1 << 20))).rejects.toThrow(/^INVALID_DCAST: timeline/);
      await expect(decodeDcastBuffer(file(4))).rejects.toThrow(/^INVALID_DCAST: not a v1 document/);
    });
  });
});
