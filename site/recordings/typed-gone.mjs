// Fails if anything typed is left in a redacted recording: node typed-gone.mjs <file.dcast> <typed>...
// Reads the file itself (not the CLI that redacted it): every string of the document and every text
// asset. Nothing may contain a typed value, or be one of its beginnings ("Jan", "jane.do").
import { readFileSync } from "node:fs";
import { gunzipSync } from "node:zlib";
import { documentJson } from "../../packages/player/dist/extras.js"; // pnpm build
const [file, ...typed] = process.argv.slice(2);
const b = readFileSync(file), n = b.readUInt32LE(8), doc = JSON.parse(await documentJson(b));
const starts = new Set(typed.flatMap((t) => Array.from({ length: t.length }, (_, i) => t.slice(0, i + 1)).filter((p) => p.trim())));
const parts = typed.flatMap((t) => [t, encodeURIComponent(t), ...t.split(/[\s@]/)]).filter((p) => p.length > 2);
const word = new RegExp(`(?<![\\w-])(?:${parts.map((p) => p.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("|")})(?![\\w'-])`, "i");
const found = [];
const look = (s, where) => { if (starts.has(s.trim()) || word.test(s)) found.push(`${where}: ${JSON.stringify(s.slice(0, 80))}`); };
const walk = (v, where) => { if (typeof v === "string") look(v, where); else if (v && typeof v === "object") for (const [k, x] of Object.entries(v)) { look(k, where); walk(x, where); } };
walk(doc.meta, "meta");
for (const e of doc.events) walk(e[2], `${e[1]} at ${e[0]} ms`);
for (const [h, a] of Object.entries(doc.assets)) if (/text|json|svg|xml/.test(a.mime)) { const raw = b.subarray(16 + n + a.off, 16 + n + a.off + a.len); look((a.enc === "gzip" ? gunzipSync(raw) : raw).toString(), `asset ${h}`); }
if (found.length) { console.error(`${file}: typed text is still there\n  ${found.slice(0, 10).join("\n  ")}`); process.exit(1); }
