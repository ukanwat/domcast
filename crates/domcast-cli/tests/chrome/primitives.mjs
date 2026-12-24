// Real-Chrome check for `domcast export --at` (frozen HTML) and the experimental viewport/theme
// retarget, against the LIVE page at the same instant (ground truth):
//  1. record fixture/rich.html (form state, canvas, shadow DOM, iframe, prefers-color-scheme CSS,
//     a scroll to y=400) at 1024x700 light;
//  2. freeze it at 3s and compare its screenshot with the live page at 1024x700 light;
//  3. freeze it with --viewport 390x844 --theme dark and compare with the live page laid out at
//     390x844 under a dark preference (the page scrolls to 400 there too);
//  4. the frozen pages make 0 requests beyond their own file;
//  5. player + @domcast/player/extras: retarget() reflows to 390 wide and evaluates dark;
//     retargetCursor() follows its target through tx/ty; annotations() list and events.
// PNGs land in $OUT (default: a temp dir) — look at them.
// Run: cargo build -p domcast-cli && pnpm --filter @domcast/player build &&
//      CHROME_NO_SANDBOX=1 node crates/domcast-cli/tests/chrome/primitives.mjs
import { spawn, execFile } from "node:child_process";
import { promisify } from "node:util";
import fs from "node:fs";
import http from "node:http";
import zlib from "node:zlib";
import os from "node:os";
import path from "node:path";
import { documentJson } from "../../../../packages/player/dist/extras.js"; // pnpm build

const here = path.dirname(new URL(import.meta.url).pathname);
const root = path.resolve(here, "../../../..");
const BIN = process.env.DOMCAST || path.join(root, "target/debug/domcast");
const PLAYER = path.join(root, "packages/player/dist/player.min.js");
// The ESM extras bundle, inlined as a classic script exposing `window.extras` (file:// pages
// cannot import modules).
const EXTRAS = fs
  .readFileSync(path.join(root, "packages/player/dist/extras.js"), "utf8")
  .replace(/export\s*\{([^}]*)\};?\s*$/, (_, names) =>
    `window.extras={${names.split(",").map((n) => { const [a, b] = n.trim().split(/\s+as\s+/); return `${b || a}:${a}`; }).join(",")}};`);
const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const OUT = process.env.OUT || fs.mkdtempSync(path.join(os.tmpdir(), "dc-prim-"));
fs.mkdirSync(OUT, { recursive: true });

// Static server for the fixture (the live page and the recording source).
const server = http.createServer((req, res) => {
  const f = path.join(here, "fixture", decodeURIComponent(new URL(req.url, "http://x").pathname));
  if (!f.startsWith(path.join(here, "fixture")) || !fs.existsSync(f) || fs.statSync(f).isDirectory()) {
    res.writeHead(404).end();
    return;
  }
  const type = f.endsWith(".png") ? "image/png" : "text/html; charset=utf-8";
  res.writeHead(200, { "content-type": type }).end(fs.readFileSync(f));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const base = `http://127.0.0.1:${server.address().port}`;

// Async: the fixture server runs in this process and must keep serving while `domcast rec` runs.
const dc = async (...args) =>
  (await promisify(execFile)(BIN, args, { encoding: "utf8", env: { ...process.env, CHROME_NO_SANDBOX: "1" } })).stdout;
const rec = path.join(OUT, "rich.dcast");
await dc("rec", `${base}/rich.html`, "-o", rec, "--duration", "3s", "--viewport", "1024x700", "-f", "-q");
await dc("annotate", rec, "add", "--at", "0.5s", "--kind", "chapter", "--text", "Form filled", "--in-place");
await dc("annotate", rec, "add", "--at", "1s", "--dur", "1s", "--kind", "callout", "--text", "Submit", "--selector", "#go", "--in-place");
// A pointer event on #go with element-relative coords (tx/ty) and off-target raw x/y, so the
// retargeted player must derive the cursor from the element.
{
  const buf = fs.readFileSync(rec);
  const metaLen = buf.readUInt32LE(8);
  const doc = JSON.parse(await documentJson(buf));
  const find = (n) => (n[1] !== "#t" && n[2] && n[2].id === "go" ? n[0] : (Array.isArray(n[3]) ? n[3].map(find).find((x) => x !== undefined) : undefined));
  const goId = find(doc.events[0][2].frame.tree);
  doc.events.push([2900, "ptr", { epoch: 0, k: "m", x: 999, y: 999, id: goId, tx: 0.25, ty: 0.5 }]);
  doc.events.sort((a, b) => a[0] - b[0]);
  const gz = zlib.gzipSync(Buffer.from(JSON.stringify(doc)));
  const head = Buffer.alloc(16);
  buf.copy(head, 0, 0, 16);
  head.writeUInt32LE(gz.length, 8);
  head.writeUInt16LE(0, 14); // plain JSON, not the structured encoding
  fs.writeFileSync(rec, Buffer.concat([head, gz, buf.subarray(16 + metaLen)]));
}
const frozen = path.join(OUT, "frozen-1024-light.html");
const retarget = path.join(OUT, "frozen-390-dark.html");
await dc("export", rec, "--at", "3s", "-o", frozen, "-f", "-q");
await dc("export", rec, "--at", "3s", "--viewport", "390x844", "--theme", "dark", "-o", retarget, "-f", "-q");

// --- minimal CDP client -------------------------------------------------------------------
const args = ["--headless=new", "--mute-audio", "--disable-gpu", "--hide-scrollbars", "--remote-debugging-port=0", `--user-data-dir=${path.join(OUT, "profile")}`, "about:blank"];
if (process.env.CHROME_NO_SANDBOX) args.unshift("--no-sandbox");
const chrome = spawn(CHROME, args, { stdio: ["ignore", "ignore", "pipe"] });
let errBuf = "";
const wsUrl = await new Promise((res) => chrome.stderr.on("data", (d) => { errBuf += d; const m = errBuf.match(/ws:\/\/\S+/); if (m) res(m[0]); }));
const port = new URL(wsUrl).port;
const page = (await (await fetch(`http://127.0.0.1:${port}/json/list`)).json()).find((t) => t.type === "page");
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((r) => ws.addEventListener("open", r));
let seq = 0;
const pending = new Map();
let requests = [];
ws.addEventListener("message", (e) => {
  const m = JSON.parse(e.data);
  if (m.id && pending.has(m.id)) { pending.get(m.id)(m.result ?? m); pending.delete(m.id); }
  else if (m.method === "Network.requestWillBeSent") requests.push(m.params.request.url);
});
const call = (method, params = {}) => new Promise((r) => { const i = ++seq; pending.set(i, r); ws.send(JSON.stringify({ id: i, method, params })); });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const evaluate = async (expression) => (await call("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true })).result?.value;
await call("Page.enable");
await call("Network.enable");

/** Load `url` at w×h under `scheme`, wait, screenshot to `name`, return { png, requests, info }. */
async function shoot(url, w, h, scheme, name, settleMs = 2500, expr = "null") {
  await call("Emulation.setDeviceMetricsOverride", { width: w, height: h, deviceScaleFactor: 1, mobile: false });
  // CDP media emulation also overrides nested frames, which would mask the player's own
  // per-iframe color scheme; player shots pass no scheme and keep the browser default.
  await call("Emulation.setEmulatedMedia", { features: scheme ? [{ name: "prefers-color-scheme", value: scheme }] : [] });
  requests = [];
  await call("Page.navigate", { url });
  await sleep(settleMs);
  const info = await evaluate(expr);
  const { data } = await call("Page.captureScreenshot", { format: "png" });
  fs.writeFileSync(path.join(OUT, name), Buffer.from(data, "base64"));
  return { png: data, requests: [...requests], info };
}

/** Fraction of pixels whose max channel difference exceeds 24, computed in Chrome. */
async function diff(a, b, name) {
  await call("Page.navigate", { url: "about:blank" });
  await sleep(200);
  const r = await evaluate(`(async () => {
    const load = (s) => new Promise((ok) => { const i = new Image(); i.onload = () => ok(i); i.src = "data:image/png;base64," + s; });
    const [A, B] = await Promise.all([load(${JSON.stringify(a)}), load(${JSON.stringify(b)})]);
    if (A.width !== B.width || A.height !== B.height) return { size: true };
    const px = (img) => { const c = document.createElement("canvas"); c.width = img.width; c.height = img.height; const x = c.getContext("2d"); x.drawImage(img, 0, 0); return x.getImageData(0, 0, c.width, c.height); };
    const da = px(A).data, db = px(B).data; const out = px(A); let n = 0;
    for (let i = 0; i < da.length; i += 4) {
      const d = Math.max(Math.abs(da[i] - db[i]), Math.abs(da[i + 1] - db[i + 1]), Math.abs(da[i + 2] - db[i + 2]));
      const hit = d > 24; if (hit) n++;
      out.data[i] = out.data[i + 1] = out.data[i + 2] = hit ? 255 : 0; out.data[i + 3] = 255;
    }
    const c = document.createElement("canvas"); c.width = A.width; c.height = A.height; c.getContext("2d").putImageData(out, 0, 0);
    return { n, total: da.length / 4, png: c.toDataURL("image/png").split(",")[1] };
  })()`);
  if (r.size) return { frac: 1, n: -1 };
  fs.writeFileSync(path.join(OUT, name), Buffer.from(r.png, "base64"));
  return { frac: r.n / r.total, n: r.n };
}

const pageInfo = `JSON.stringify({ scrollY, w: innerWidth, dark: matchMedia("(prefers-color-scheme: dark)").matches })`;
const playerPage = (opts, name) => {
  const b64 = fs.readFileSync(rec).toString("base64");
  const vp = opts.viewport || { w: 1024, h: 700 };
  const f = path.join(OUT, name);
  fs.writeFileSync(f, `<!doctype html><style>html,body{margin:0;overflow:hidden}#m{width:${vp.w}px;height:${vp.h}px}</style><div id=m></div>
<script>${fs.readFileSync(PLAYER, "utf8").replace(/<\/script/g, "<\\/script")}</script>
<script>${EXTRAS.replace(/<\/script/g, "<\\/script")}</script>
<script>(async()=>{const bytes=Uint8Array.from(atob("${b64}"),c=>c.charCodeAt(0));
const o=${JSON.stringify(opts)};
window.p=await window.domcast.createPlayer(document.getElementById("m"),{src:bytes,fit:"none",transform:o.viewport?extras.retarget(o):undefined});
window.track=extras.annotations(p);window.cur=extras.retargetCursor(p);
window.events=[];track.on(a=>events.push(a.id));await p.seek(3000);document.title="DONE";})();</script>`);
  return "file://" + f;
};
const playerInfo = `(() => { const w = document.querySelector("iframe").contentWindow; return JSON.stringify({ w: w.innerWidth, dark: w.matchMedia("(prefers-color-scheme: dark)").matches, scrollY: w.scrollY }); })()`;

const results = {};
const live = await shoot(`${base}/rich.html`, 1024, 700, "light", "live-1024-light.png", 3000, pageInfo);
const fz = await shoot("file://" + frozen, 1024, 700, "dark", "frozen-1024-light.png", 1500, pageInfo);
const live2 = await shoot(`${base}/rich.html`, 390, 844, "dark", "live-390-dark.png", 3000, pageInfo);
const fz2 = await shoot("file://" + retarget, 390, 844, "light", "frozen-390-dark.png", 1500, pageInfo);
const pl = await shoot(playerPage({}, "player-1024.html"), 1024, 700, null, "player-1024-light.png", 2000, playerInfo);
const pl2 = await shoot(playerPage({ viewport: { w: 390, h: 844 }, colorScheme: "dark" }, "player-390.html"), 390, 844, null, "player-390-dark.png", 2000, playerInfo);
const api = JSON.parse(await evaluate(`(async () => {
  const c = cur.cursor(), r = p.rect("#go");
  const cursor = Math.abs(c.x - (r.x + 0.25 * r.w)) < 0.01 && Math.abs(c.y - (r.y + 0.5 * r.h)) < 0.01 && c.x !== 999;
  const list = track.list().map((a) => a.id);
  await p.seek(0); events.length = 0; p.play(); await new Promise((r) => setTimeout(r, 2300)); p.pause();
  return JSON.stringify({ list, events: [...events], cursor, c: [c.x, c.y], r });
})()`));

results.frozenVsLive = await diff(live.png, fz.png, "diff-live-frozen-1024.png");
results.retargetVsLive = await diff(live2.png, fz2.png, "diff-live-frozen-390-dark.png");
results.playerVsLive = await diff(live.png, pl.png, "diff-live-player-1024.png");
results.playerRetargetVsLive = await diff(live2.png, pl2.png, "diff-live-player-390-dark.png");
const localOnly = (rs) => rs.filter((u) => !u.startsWith("file:") && !u.startsWith("data:"));

const f = (x) => `${(x.frac * 100).toFixed(3)}% (${x.n} px)`;
const checks = {
  "live page reached the recorded scroll": JSON.parse(live.info).scrollY === 400,
  "frozen page opens at the recorded scroll without script": JSON.parse(fz.info).scrollY === 400,
  "frozen page makes 0 network requests": localOnly(fz.requests).length === 0 && localOnly(fz2.requests).length === 0,
  [`frozen == live at 1024x700 light: ${f(results.frozenVsLive)} <= 0.05%`]: results.frozenVsLive.frac <= 0.0005,
  "frozen page ignores the viewer's (dark) OS preference": JSON.parse(fz.info).dark === true,
  [`retargeted frozen == live at 390x844 dark: ${f(results.retargetVsLive)} <= 0.5% (canvas bitmap antialiasing)`]: results.retargetVsLive.frac <= 0.005,
  "player retarget lays out at 390 and evaluates dark": (() => { const i = JSON.parse(pl2.info); return i.w === 390 && i.dark === true; })(),
  "retargeted player cursor follows its target via tx/ty": api.cursor === true,
  "extras annotations(player).list() returns the track": api.list.join() === "a1,a2",
  "annotation events fire in order during playback": api.events.join() === "a1,a2",
};
console.log(`player vs live (informational): 1024 light ${f(results.playerVsLive)}, 390 dark ${f(results.playerRetargetVsLive)}`);
let ok = true;
for (const [k, v] of Object.entries(checks)) {
  console.log(`${v ? "ok  " : "FAIL"} ${k}`);
  ok &&= v;
}
console.log(`PNGs: ${OUT}`);
ws.close();
chrome.kill();
server.close();
console.log(ok ? "PASS primitives" : "FAIL primitives");
process.exit(ok ? 0 : 1);
