// A seek ends with its own picture in every engine (Chromium, and Playwright's Firefox and WebKit
// when installed): an <img> whose src the page changed shows the recorded picture of that time as
// soon as seek() resolves, not the one before it (Firefox's decode() right after a new src resolves
// for the picture still up). Each seek is read at once.
// Run: pnpm build && node tests/chrome/image-seek.mjs [engine...]  (DIST=another build's directory)
import fs from "node:fs";
import http from "node:http";
import { createRequire } from "node:module";
import path from "node:path";
import zlib from "node:zlib";
import { dcast, makeDoc } from "./harness.mjs";

const here = path.dirname(new URL(import.meta.url).pathname);
const dist = process.env.DIST || path.join(here, "../../dist");
const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
let pw;
try {
  pw = createRequire(path.join(here, "../../../playwright/package.json"))("playwright");
} catch {
  console.log("SKIP image-seek: playwright not installed");
  process.exit(0);
}

/** A PNG of one colour, large enough that decoding it takes a while. */
const png = (rgb, w = 1200, h = 900) => {
  const crc = (b) => { let c = ~0; for (const x of b) { c ^= x; for (let k = 0; k < 8; k++) c = c & 1 ? (c >>> 1) ^ 0xedb88320 : c >>> 1; } return ~c >>> 0; };
  const chunk = (t, d) => { const b = Buffer.concat([Buffer.from(t, "latin1"), d]); const o = Buffer.alloc(b.length + 8); o.writeUInt32BE(d.length, 0); b.copy(o, 4); o.writeUInt32BE(crc(b), b.length + 4); return o; };
  const head = Buffer.alloc(13); head.writeUInt32BE(w, 0); head.writeUInt32BE(h, 4); head[8] = 8; head[9] = 2;
  const row = Buffer.concat([Buffer.from([0]), Buffer.concat(Array(w).fill(Buffer.from(rgb)))]);
  return Buffer.concat([Buffer.from("\x89PNG\r\n\x1a\n", "latin1"), chunk("IHDR", head), chunk("IDAT", zlib.deflateSync(Buffer.concat(Array(h).fill(row)))), chunk("IEND", Buffer.alloc(0))]);
};
const N = 8;
const assets = Object.fromEntries(Array.from({ length: N }, (_, i) => [`${i}`.padStart(16, "a"), { bytes: png([i * 30, 255 - i * 30, 128]), mime: "image/png" }]));
const ref = (i) => `dcast://a/${`${i}`.padStart(16, "a")}`;
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, [[5, "img", { src: ref(0), width: "300", height: "200" }, []]]]]]]];
const file = dcast(makeDoc({ tree }, Array.from({ length: N - 1 }, (_, i) => [(i + 1) * 100, "mut", { epoch: 0, attr: [[5, "src", ref(i + 1)]] }]), N * 100), assets);
const page = `<!doctype html><style>body{margin:0}</style><div id=m style="width:800px;height:500px"></div>
<script src="/player.min.js"></script><script>
window.go=(async()=>{const p=await domcast.createPlayer(document.getElementById("m"),{src:new Uint8Array(await (await fetch("/f.dcast")).arrayBuffer())});
const out=[];for(const i of [0,1,2,3,5,4,6,7,2,6,1,7,3]){let err;await p.seek(i*100+50).catch(e=>err=String(e.message||e));const img=[...document.querySelectorAll("#m iframe")].pop().contentDocument.querySelector("img");
const x=new OffscreenCanvas(1,1).getContext("2d");try{x.drawImage(img,0,0,1,1)}catch(e){}const c=x.getImageData(0,0,1,1).data;out.push([i,Math.round(c[0]/30),c[3],...(err?[err]:[])]);}
return out})();</script>`;
const server = http.createServer((q, r) => {
  if (q.url === "/") return r.writeHead(200, { "content-type": "text/html" }).end(page);
  if (q.url === "/f.dcast") return r.end(file);
  const f = path.join(dist, path.basename(q.url));
  fs.existsSync(f) ? r.writeHead(200, { "content-type": "text/javascript" }).end(fs.readFileSync(f)) : r.writeHead(404).end();
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const env = { ...process.env, MOZ_DISABLE_CONTENT_SANDBOX: "1", MOZ_DISABLE_GMP_SANDBOX: "1", MOZ_DISABLE_RDD_SANDBOX: "1", MOZ_DISABLE_SOCKET_PROCESS_SANDBOX: "1" };
let ok = true;
const only = process.argv.slice(2);
for (const name of only.length ? only : ["chromium", "firefox", "webkit"]) {
  let b;
  try {
    b = await pw[name].launch(name === "chromium" ? { executablePath: CHROME, args: ["--mute-audio", "--disable-features=OptimizationGuideModelDownloading,OptimizationHintsFetching,OptimizationTargetPrediction,OptimizationHints", ...(process.env.CHROME_NO_SANDBOX ? ["--no-sandbox"] : [])] } : { env });
  } catch (e) {
    console.log(`SKIP image-seek ${name}: ${String(e.message).split("\n")[0]}`);
    continue;
  }
  try {
    const t = await b.newPage();
    await t.goto(`http://127.0.0.1:${server.address().port}/`);
    const r = await t.evaluate(() => window.go);
    const pass = r.length === 13 && r.every(([want, got, a, err]) => want === got && a === 255 && !err);
    if (!pass) ok = false;
    console.log(`${pass ? "PASS" : "FAIL"} image-seek ${name} ${b.version()}: ${JSON.stringify(r)}`);
  } finally {
    await b.close();
  }
}
server.close();
process.exit(ok ? 0 : 1);
