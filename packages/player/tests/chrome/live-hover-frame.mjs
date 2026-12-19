import fs from "node:fs";
// Real-Chrome check that the live replica's hover stays where the viewer's pointer is while the
// page's frames keep arriving under a still pointer, also inside an embedded frame (jsdom has
// no hit testing). Hover is the viewer's own: a frame never moves it elsewhere.
// (Before: each frame re-hit-tested the top document only, which put the hover on the <iframe>
// element: a button under the pointer inside a frame lost its hover with every frame. Found
// by the live lab, tools/live-lab.)
// Run: pnpm build && node tests/chrome/live-hover-frame.mjs  (CHROME=path, PLAYER=other player-live.min.js, CHROME_NO_SANDBOX=1 inside sandboxes)
import os from "node:os"; import path from "node:path"; import { spawn } from "node:child_process";
const here = path.dirname(new URL(import.meta.url).pathname);
const P = process.env.PLAYER || path.join(here, "../../dist/player-live.min.js");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "dc-hoverframe-"));
const nested = { url: "https://e.test/frame", title: "", vp: { w: 400, h: 100, dpr: 1 }, scroll: [0, 0], sheets: [],
  tree: [20, "#doc", {}, [[21, "html", {}, [[22, "head", {}, []], [23, "body", { style: "margin:0" }, [[24, "span", { id: "fb", style: "display:inline-block;margin:20px;padding:10px 20px;border:1px solid #333" }, [[25, "#t", "Frame button"]]]]]]]]] };
const kf = (n) => [n * 100, "kf", { epoch: 0, frame: { url: "https://e.test/", title: "T", vp: { w: 800, h: 400, dpr: 1 }, colorScheme: "light", scroll: [0, 0], sheets: [], scrollbars: "hidden",
  tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", { style: "margin:0" }, [
    [5, "p", { id: "tick" }, [[6, "#t", `tick ${n}`]]],
    [10, "iframe", { id: "ex", style: "position:absolute;left:100px;top:100px;width:400px;height:100px;border:3px solid #999" }, [[11, "#f", nested]]],
  ]]]]]] } }];
const page = `<!doctype html><body style="margin:0"><div id=stage style="width:800px;height:400px"></div>
<script>
// A stubbed stream server: HELLO, the page's keyframe, control granted; window.__tick() sends
// the page's next state (its text ticks, as real pages' do).
const enc = (type, seq, body) => { const out = new Uint8Array(5 + body.length); out[0] = type; new DataView(out.buffer).setUint32(1, seq, true); out.set(body, 5); return out.buffer; };
const json = (v) => new TextEncoder().encode(JSON.stringify(v));
const kf = ${kf.toString()};
const nested = ${JSON.stringify(nested)};
let seq = 1;
window.WebSocket = class { constructor() { window.__ws = this; this.readyState = 0; setTimeout(() => { this.readyState = 1; this.onopen && this.onopen();
  this.push(enc(1, 0, json({ v: 1, serverTime: Date.now(), seqHead: 1, t0: Date.now(), clientId: 1, canControl: true, meta: null })));
  this.push(enc(2, seq, json(kf(1)))); }, 0); }
  send(b) { const u = new Uint8Array(b); if (u[0] === 0x21) setTimeout(() => this.push(enc(0x22, 0, json({ you: true, holder: 1 }))), 0); }
  close() {} push(d) { this.onmessage && this.onmessage({ data: d }); } };
window.__tick = (n) => __ws.push(enc(2, ++seq, json(kf(n))));
</script>
<script>${fs.readFileSync(P, "utf8").replace(/<\/script/g, "<\\/script")}</script>
<script>
window.domcast.createLivePlayer(document.getElementById("stage"), { src: "ws://stub", cache: false, fit: "none" }).then((p) => { window.p = p; p.requestControl(); });
</script>`;
fs.writeFileSync(path.join(tmp, "page.html"), page);
const chrome = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const port = 9700 + Math.floor(Math.random() * 200);
const args = ["--headless=new", "--no-first-run", "--mute-audio", `--user-data-dir=${tmp}/prof`, "--window-size=800,400", `--remote-debugging-port=${port}`, `file://${tmp}/page.html`];
if (process.env.CHROME_NO_SANDBOX) args.unshift("--no-sandbox");
const proc = spawn(chrome, args, { stdio: "ignore" });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const seen = [];
try {
  let list = [];
  for (let i = 0; i < 50 && !list.some((t) => t.type === "page"); i++) { try { list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json(); } catch {} await sleep(200); }
  const ws = new WebSocket(list.find((t) => t.type === "page").webSocketDebuggerUrl); await new Promise((r) => ws.addEventListener("open", r));
  let id = 0; const pending = new Map();
  ws.addEventListener("message", (m) => { const d = JSON.parse(m.data); if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); } });
  const call = (method, params) => new Promise((r) => { const i = ++id; pending.set(i, r); ws.send(JSON.stringify({ id: i, method, params })); setTimeout(() => pending.has(i) && (pending.delete(i), r({ timeout: method })), 5000); });
  const ev = async (e) => (await call("Runtime.evaluate", { expression: e, returnByValue: true })).result?.result?.value;
  const sub = "document.querySelector('#stage iframe').contentDocument.getElementById('ex').contentDocument";
  for (let i = 0; i < 50 && !(await ev(`!!(window.p && p.hasControl() && ${sub}?.getElementById('fb'))`)); i++) await sleep(100);
  const at = await ev(`(() => { const f = document.querySelector('#stage iframe'); const o = f.getBoundingClientRect(); const x = f.contentDocument.getElementById('ex'); const xb = x.getBoundingClientRect(); const b = ${sub}.getElementById('fb').getBoundingClientRect(); return { x: o.left + xb.left + x.clientLeft + b.left + b.width / 2, y: o.top + xb.top + x.clientTop + b.top + b.height / 2 }; })()`);
  for (const dx of [-60, -30, 0]) { await call("Input.dispatchMouseEvent", { type: "mouseMoved", x: at.x + dx, y: at.y }); await sleep(30); }
  const state = () => ev(`(${sub}.getElementById('fb').getAttribute('data-dc-s') || '')`);
  seen.push(["moved", await state()]);
  // The page's frames keep coming; the pointer does not move.
  for (let n = 2; n <= 6; n++) { await ev(`__tick(${n})`); await sleep(80); seen.push([`frame ${n}`, await state()]); }
  ws.close();
} finally {
  proc.kill();
  await new Promise((r) => (proc.exitCode !== null ? r() : proc.once("exit", r)));
  try { fs.rmSync(tmp, { recursive: true, force: true }); } catch {}
}
const hovered = (s) => s.split(" ").includes("hover");
const checks = {
  "the element under the pointer in a frame is hovered": hovered(seen[0]?.[1] ?? ""),
  "it stays hovered as the page's frames arrive under the still pointer": seen.length === 6 && seen.slice(1).every(([, s]) => hovered(s)),
};
let ok = true;
for (const [k, v] of Object.entries(checks)) { ok &&= v; console.log(`${v ? "ok  " : "FAIL"} ${k}`); }
console.log(JSON.stringify(seen));
process.exit(ok ? 0 : 1);
