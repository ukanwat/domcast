// The structured timeline encoding (SCHEMA.md §1.1), decoder only: columns back to the document's
// JSON text. The encoder and the same decoder in Rust: crates/domcast-format/src/timeline.rs.

/** A context's columns by role, its strings so far, and its last number per decimal count. */
interface Ctx {
  c: Record<string, number>;
  s: string[];
  n: number[];
}

const HASH = /^[0-9a-f]{16}$/;

/**
 * The JSON text of `b`, at most `max` characters. Every item reads at least one byte of its column
 * and a repeated text is shared, not copied, so work and memory are bounded by the input until the
 * length is known to fit.
 */
export function decodeTimeline(b: Uint8Array, max: number): string {
  const bad = (): never => {
    throw new Error("INVALID_DCAST: timeline");
  };
  const at: number[] = [];
  const end: number[] = [];
  let pos = 0;
  const varint = (next: () => number): number => {
    let v = 0;
    let c;
    for (let m = 1; ; m *= 128) {
      if (m > 2 ** 49) bad();
      v += ((c = next()) & 127) * m;
      if (c < 128) return v;
    }
  };
  const head = () => varint(() => b[pos++] ?? bad());
  const size = head();
  if (size > max) bad();
  for (let i = head(); i--; ) end.push(head());
  end.forEach((n, i) => {
    at[i] = pos;
    end[i] = pos += n;
  });
  if (pos !== b.length || end.length < 2) bad();
  const texts = new TextDecoder().decode(b.subarray(at[0], end[0])).split("\0").reverse();

  let used = 2;
  const all = new Map<string, Ctx>();
  const ctx = (name: string): Ctx => {
    let c = all.get(name);
    if (!c) all.set(name, (c = { c: {}, s: [], n: [] }));
    return c;
  };
  const byte = (i: number): number => (at[i] < end[i] ? b[at[i]++] : bad());
  const col = (c: Ctx, role: string) => (c.c[role] ??= used++);
  const get = (c: Ctx, role: string) => {
    const i = col(c, role);
    return varint(() => byte(i));
  };
  const signed = (c: Ctx, role: string) => {
    const v = get(c, role);
    return v % 2 ? -(v + 1) / 2 : v / 2;
  };
  // The column ends with a separator, so its last piece is not a text.
  const raw = (): string => (texts.length > 1 ? texts.pop()! : bad());
  const str = (c: Ctx): string => {
    const i = get(c, "s");
    if (i > 2) return c.s[i - 3] ?? bad();
    let s = i > 1 ? "dcast://a/" : "";
    if (i) for (let k = 8; k--; ) s += byte(1).toString(16).padStart(2, "0");
    else s = raw();
    c.s.push(s);
    return s;
  };
  const list = (n: number, item: (i: number) => string): string => {
    let s = "";
    for (let i = 0; i < n; i++) s += (i ? "," : "") + item(i);
    return s;
  };
  const fits = (s: string): string => (s.length > size ? bad() : s);

  const names = ctx('"');
  const nameList = (n: number): string[] => {
    const a = [];
    while (n-- > 0) a.push(str(names));
    return a;
  };
  const shapes: string[][] = [];
  const heads: [string, [number, string[]][]][] = [];
  /** Each node's text when last written, and the last id inside it. */
  const nodes = new Map<number, [string, number]>();
  let last = 0;

  const value = (name: string): string => {
    const c = ctx(name);
    const k = get(c, "k");
    if (k < 3) return ["null", "true", "false"][k];
    if (k === 3) return `"${str(c)}"`;
    if (k === 4) return raw();
    if (k === 5) {
      const f = new DataView(new ArrayBuffer(4));
      for (let i = 0; i < 4; i++) f.setUint8(i, byte(col(c, "f" + i)));
      return String(f.getFloat32(0));
    }
    if (k === 6) {
      const n = get(c, "n");
      return `[${list(n, (i) => value(name + (n < 4 ? i : "*")))}]`;
    }
    if (k === 7) return node();
    if (k < 15) {
      const d = k - 8;
      const x = (c.n[d] = (c.n[d] ?? 0) + signed(c, "d"));
      const s = String(Math.abs(x)).padStart(d + 1, "0");
      return (x < 0 ? "-" : "") + (d ? s.slice(0, -d) + "." + s.slice(-d) : s);
    }
    if (k - 15 === shapes.length) shapes.push(nameList(get(names, "n")));
    const keys = shapes[k - 15] ?? bad();
    return `{${list(keys.length, (i) => `"${keys[i]}":` + value(HASH.test(keys[i]) ? "" : keys[i]))}}`;
  };

  const node = (): string => {
    const h = get(names, "h");
    const id = (last += 1 + signed(names, "i"));
    if (!h) {
      const [s, l] = nodes.get(id) ?? bad();
      last = l;
      return s;
    }
    if (h > heads.length) {
      const tag = str(names);
      const parts: [number, string[]][] = [];
      for (let n = get(names, "n"); n-- > 0; ) {
        const p = get(names, "n");
        parts.push([p, nameList(p - 3)]);
      }
      heads.push([tag, parts]);
    }
    const [tag, parts] = heads[h - 1] ?? bad();
    let s = `[${id},"${tag}"`;
    for (const [p, keys] of parts) {
      s +=
        "," +
        (p > 2
          ? `{${list(keys.length, (i) => `"${keys[i]}":"${str(ctx("@" + keys[i]))}"`)}}`
          : p > 1
            ? `"${str(ctx("#"))}"`
            : p
              ? `[${list(get(ctx("#"), "n"), node)}]`
              : value(tag));
    }
    nodes.set(id, [fits((s += "]")), last]);
    return s;
  };
  return fits(value(""));
}
