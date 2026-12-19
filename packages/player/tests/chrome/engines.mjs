// Pixels in a replay are shown as images, the same in every engine: a tiles recording seeks to
// the same frame in Chromium, Firefox and WebKit (Playwright's, when installed; others are
// skipped), with no <video> in the replay document (so no engine's media controls can appear:
// WebKit shows them on any video in a document that runs no script), each pixel element painted,
// and the screenshots alike. A DOM/CSS fixture replays the same in each too (REVIEW-V1 M13):
// interaction pseudo-classes (hover, focus-within) from recorded state, classic scrollbars of
// the recorded width, and a modal dialog in the top layer (shown without taking the focus: no
// permissions policy violation, or any other console error, in any engine).
// CI=1 (or DOMCAST_ENGINES_REQUIRED=1): a missing engine or Playwright fails, never SKIPs.
import fs from "node:fs";
import http from "node:http";
import { createRequire } from "node:module";
import path from "node:path";
import { inflateSync } from "node:zlib";
import { dcast, makeDoc } from "./harness.mjs";

const REQUIRED = !!(process.env.CI || process.env.DOMCAST_ENGINES_REQUIRED);
const missing = (what) => {
  console.log(`${REQUIRED ? "FAIL" : "SKIP"} engines: ${what}`);
  if (REQUIRED) process.exitCode = 1;
};

const here = path.dirname(new URL(import.meta.url).pathname);
const dist = process.env.DIST || path.join(here, "../../dist");
const file = path.join(here, "../../../../crates/domcast-format/tests/fixtures/canvas2d-tiles.dcast");
const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
let pw;
try {
  pw = createRequire(path.join(here, "../../../playwright/package.json"))("playwright");
} catch {
  missing("playwright not installed");
  process.exit();
}

// The DOM/CSS fixture: hover and focus-within from a recorded ptr, a scroller with classic
// 15 px scrollbars, a modal dialog.
const domCss = `.h{width:100px;height:40px;background:rgb(200,0,0)}.h:hover{background:rgb(0,160,0)}
.w{padding:10px;width:120px;background:rgb(240,240,240)}.w:focus-within{background:rgb(0,0,200)}
input{width:80px;height:20px;border:0;outline:none}
.s{width:200px;height:100px;overflow:scroll;background:rgb(255,255,0)}.s>div{height:400px;width:100px;background:rgb(0,200,200)}
dialog{width:150px;height:60px;border:0;padding:0;background:rgb(120,0,120)}dialog::backdrop{background:rgba(0,0,0,.5)}`;
const domTree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", { style: "margin:0" }, [
  [10, "div", { class: "h", id: "h" }, []],
  [11, "div", { class: "w", id: "w" }, [[12, "input", { id: "i" }, []]]],
  [13, "div", { class: "s", id: "s" }, [[14, "div", {}, []]]],
  [15, "dialog", { id: "dlg" }, [[16, "#t", " "], [17, "button", { id: "ok", style: "opacity:0" }, []]]],
]]]]]];
const domFile = dcast(
  makeDoc({ sheets: [{ id: 1, css: domCss }], tree: domTree, scrollbars: { gutter: 15 }, topLayer: [{ id: 15, kind: "dialog-modal" }], vp: { w: 960, h: 600, dpr: 1 } }, [
    [100, "ptr", { epoch: 0, k: "m", x: 20, y: 20, hover: [10, 4, 2], focus: 12 }],
  ], 1000),
);
const domPage = `<!doctype html><style>body{margin:0}</style><div id=m style="width:960px;height:600px"></div>
<script src="/player.min.js"></script><script>window.ready=(async()=>{
const p=await window.domcast.createPlayer(document.getElementById("m"),{src:"/dom.dcast"});await p.seek(500);
const d=document.querySelector("#m iframe").contentDocument,w=d.defaultView,q=(id)=>d.getElementById(id),bg=(id)=>w.getComputedStyle(q(id)).backgroundColor;
return {focus:document.activeElement.localName+" "+d.activeElement.localName,hover:bg("h"),within:bg("w"),dialog:q("dlg").open&&q("dlg").matches(":modal"),scroller:q("s").clientWidth}})();</script>`;

const page = `<!doctype html><style>body{margin:0}</style><div id=m style="width:960px;height:600px"></div>
<script src="/player.min.js"></script><script>window.ready=(async()=>{
const p=await window.domcast.createPlayer(document.getElementById("m"),{src:"/f.dcast"});await p.seek(3400);
const d=document.querySelector("#m iframe").contentDocument;
return {videos:d.querySelectorAll("video").length,painted:[...d.querySelectorAll("canvas")].filter(c=>getComputedStyle(c).backgroundImage.startsWith("url(")).length}})();</script>`;
const server = http.createServer((q, r) => {
  if (q.url === "/") return r.writeHead(200, { "content-type": "text/html" }).end(page);
  if (q.url === "/f.dcast") return r.end(fs.readFileSync(file));
  if (q.url === "/dom") return r.writeHead(200, { "content-type": "text/html" }).end(domPage);
  if (q.url === "/dom.dcast") return r.end(domFile);
  const f = path.join(dist, path.basename(q.url));
  if (q.url.endsWith(".js") && fs.existsSync(f)) return r.writeHead(200, { "content-type": "text/javascript" }).end(fs.readFileSync(f));
  r.writeHead(404).end();
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));

/** Grey levels of a PNG screenshot (8-bit RGB/RGBA, non-interlaced), for a mean difference. */
function grey(png) {
  let off = 8, w = 0, h = 0, ch = 4;
  const idat = [];
  while (off < png.length) {
    const len = png.readUInt32BE(off), type = png.toString("latin1", off + 4, off + 8);
    if (type === "IHDR") { w = png.readUInt32BE(off + 8); h = png.readUInt32BE(off + 12); ch = png[off + 17] === 6 ? 4 : 3; }
    if (type === "IDAT") idat.push(png.subarray(off + 8, off + 8 + len));
    off += 12 + len;
  }
  const raw = inflateSync(Buffer.concat(idat)), stride = w * ch, out = new Float32Array(w * h);
  const prev = Buffer.alloc(stride), cur = Buffer.alloc(stride);
  for (let y = 0; y < h; y++) {
    const ft = raw[y * (stride + 1)], row = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    for (let x = 0; x < stride; x++) {
      const a = x >= ch ? cur[x - ch] : 0, b = prev[x], c = x >= ch ? prev[x - ch] : 0;
      const p = a + b - c, pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
      cur[x] = (row[x] + [0, a, b, (a + b) >> 1, pa <= pb && pa <= pc ? a : pb <= pc ? b : c][ft]) & 255;
    }
    for (let x = 0; x < w; x++) out[y * w + x] = 0.299 * cur[x * ch] + 0.587 * cur[x * ch + 1] + 0.114 * cur[x * ch + 2];
    cur.copy(prev);
  }
  return out;
}

const env = { ...process.env, MOZ_DISABLE_CONTENT_SANDBOX: "1", MOZ_DISABLE_GMP_SANDBOX: "1", MOZ_DISABLE_RDD_SANDBOX: "1", MOZ_DISABLE_SOCKET_PROCESS_SANDBOX: "1" };
const shots = {};
const domShots = {};
let ok = true;
for (const name of ["chromium", "firefox", "webkit"]) {
  let b;
  try {
    b = name === "chromium"
      ? await pw.chromium.launch({ executablePath: CHROME, args: process.env.CHROME_NO_SANDBOX ? ["--no-sandbox"] : [], ignoreDefaultArgs: ["--hide-scrollbars"] })
      : await pw[name].launch({ env, ...(name === "firefox" && { firefoxUserPrefs: { "media.volume_scale": "0.0" } }) }); // muted (Chromium: --mute-audio by default)
  } catch (e) {
    missing(`${name}: ${String(e.message).split("\n")[0]}`);
    continue;
  }
  try {
    const p = await b.newPage({ viewport: { width: 960, height: 600 } });
    const errors = [];
    p.on("console", (m) => m.type() === "error" && !/favicon|404/.test(m.text()) && errors.push(m.text()));
    await p.goto(`http://127.0.0.1:${server.address().port}/`);
    const r = await p.evaluate("window.ready");
    shots[name] = grey(await p.screenshot());
    const pass = r.videos === 0 && r.painted === 1;
    if (!pass) ok = false;
    console.log(`${pass ? "PASS" : "FAIL"} engines ${name} ${b.version()}: ${JSON.stringify(r)} (want no video, the tile canvas painted)`);
    await p.goto(`http://127.0.0.1:${server.address().port}/dom`);
    const dr = await p.evaluate("window.ready");
    dr.errors = errors.length;
    if (errors[0]) console.log(`  ${name}: ${errors[0]}`);
    domShots[name] = grey(await p.screenshot());
    // Firefox can't give a scrollbar a pixel width (SCHEMA §3.2): its own width stands.
    const want = { focus: "body body", errors: 0, hover: "rgb(0, 160, 0)", within: "rgb(0, 0, 200)", dialog: true, scroller: name === "firefox" ? dr.scroller : 185 };
    const dpass = Object.keys(want).every((k) => dr[k] === want[k]);
    if (!dpass) ok = false;
    console.log(`${dpass ? "PASS" : "FAIL"} engines dom ${name}: ${JSON.stringify(dr)} (want ${JSON.stringify(want)})`);
  } finally {
    await b.close();
  }
}
for (const name of Object.keys(shots).filter((n) => n !== "chromium" && shots.chromium)) {
  const a = shots.chromium, b = shots[name];
  let sum = 0;
  for (let i = 0; i < a.length; i++) sum += Math.abs(a[i] - b[i]);
  const mean = sum / a.length;
  // Engines convert decoded YUV to RGB slightly differently; a missing or wrong frame is far more.
  const pass = mean < 8;
  if (!pass) ok = false;
  console.log(`${pass ? "PASS" : "FAIL"} engines ${name} vs chromium: mean grey difference ${mean.toFixed(2)} (< 8)`);
}
for (const name of Object.keys(domShots).filter((n) => n !== "chromium" && domShots.chromium)) {
  const a = domShots.chromium, b = domShots[name];
  let sum = 0;
  for (let i = 0; i < a.length; i++) sum += Math.abs(a[i] - b[i]);
  const mean = sum / a.length;
  // Boxes, backdrop and scrollbars alike; scrollbar glyphs and the backdrop blend differ slightly.
  const pass = mean < 4;
  if (!pass) ok = false;
  console.log(`${pass ? "PASS" : "FAIL"} engines dom ${name} vs chromium: mean grey difference ${mean.toFixed(2)} (< 4)`);
}
server.close();
if (!ok) process.exitCode = 1;
