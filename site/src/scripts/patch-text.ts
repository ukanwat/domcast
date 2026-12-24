// Rewrites one text everywhere in a .dcast, in the browser: the visible text, its accessible names,
// data-* attributes and the click labels, at every moment. The container is a 16-byte header, the gzipped
// document and the asset pack (SCHEMA.md §1); only the document changes, and is written as plain JSON.
import { readSection } from "../../../packages/player/src/decode";
const NAMES = new Set(["aria-label", "title", "alt", "placeholder", "value", "label", "name", "text"]);

const named = (k: string) => NAMES.has(k) || k.startsWith("data-");

/** `from` as a whole word or phrase, replaced by `to`. Very short texts must match completely. */
export function swapText(s: string, from: string, to: string): string {
  if (from.length < 4) return s.trim() === from ? s.replace(from, () => to) : s;
  const word = /[\p{L}\p{N}]/u;
  let out = "", i = 0;
  for (let k = s.indexOf(from); k >= 0; k = s.indexOf(from, i)) {
    const whole = !(word.test(s[k - 1] || "") && word.test(from[0])) && !(word.test(s[k + from.length] || "") && word.test(from[from.length - 1]));
    out += s.slice(i, k) + (whole ? to : from);
    i = k + from.length;
  }
  return out + s.slice(i);
}

const pipe = (b: BlobPart, t: GenericTransformStream) => new Response(new Blob([b]).stream().pipeThrough(t as TransformStream)).arrayBuffer();

export async function patchText(file: ArrayBuffer, from: string, to: string): Promise<ArrayBuffer> {
  const len = new DataView(file).getUint32(8, true);
  const doc = JSON.parse((await readSection(new Uint8Array(file))).json);
  const sw = (s: string) => swapText(s, from, to);
  const walk = (v: any) => {
    if (Array.isArray(v)) {
      if (v[1] === "#t" && typeof v[2] === "string") v[2] = sw(v[2]);
      else for (const x of v) if (x && typeof x === "object") walk(x);
    } else for (const k in v) {
      if (typeof v[k] === "string") { if (named(k)) v[k] = sw(v[k]); }
      else if (k === "txt") for (const t of v.txt) t[1] = sw(t[1]);
      else if (k === "attr") for (const a of v.attr) { if (a[2] && named(a[1])) a[2] = sw(a[2]); }
      else if (v[k] && typeof v[k] === "object") walk(v[k]);
    }
  };
  walk(doc.events);
  const body = await pipe(JSON.stringify(doc), new CompressionStream("gzip"));
  const out = new Uint8Array(16 + body.byteLength + file.byteLength - 16 - len);
  out.set(new Uint8Array(file, 0, 16));
  new DataView(out.buffer).setUint32(8, body.byteLength, true);
  new DataView(out.buffer).setUint16(14, 0, true); // not the structured encoding
  out.set(new Uint8Array(body), 16);
  out.set(new Uint8Array(file, 16 + len), 16 + body.byteLength);
  return out.buffer;
}
