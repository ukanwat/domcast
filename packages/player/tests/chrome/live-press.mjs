import fs from "node:fs";
// Real-Chrome check that a press in the live replica goes to the page wherever the page would
// take it (jsdom has no layout): on text overflowing its box, on a stretched link's ::after
// (the whole card is the link), near the edge of a scaled-up button. Only a press on a
// scrollbar that is there stays the replica's own (it drags the replica's scroller). The
// viewer holds control over a stubbed WebSocket; the presses it sends are read back.
// (Before: these presses were taken for scrollbar presses and never sent, so the click did
// nothing. Found by the live lab, tools/live-lab.)
// Run: pnpm build && node tests/chrome/live-press.mjs  (CHROME=path, PLAYER=other player-live.min.js, CHROME_NO_SANDBOX=1 inside sandboxes)
import os from "node:os"; import path from "node:path"; import { spawn } from "node:child_process";
const here = path.dirname(new URL(import.meta.url).pathname);
const P = process.env.PLAYER || path.join(here, "../../dist/player-live.min.js");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "dc-press-"));
const css = `body{margin:0;font:16px/20px sans-serif}
#ovf{position:absolute;left:20px;top:20px;width:200px;height:20px;background:#eef}
.card{position:absolute;left:20px;top:80px;width:300px;height:120px;background:#fff;box-shadow:0 0 0 1px #999}
.card a{display:block;width:max-content}.card a::after{content:"";position:absolute;inset:0}
#grow{position:absolute;left:400px;top:20px;width:120px;height:40px;transform:scale(1.3);border:2px solid #333}
#sc{position:absolute;left:400px;top:120px;width:200px;height:100px;overflow-y:scroll;border:3px solid #333}`;
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[4, "style", {}, [[5, "#t", css]]]]], [6, "body", {}, [
  [7, "div", { id: "ovf" }, [[8, "#t", "Overflowing text that wraps onto a second and a third line below its box"]]],
  [9, "div", { class: "card" }, [[10, "a", { href: "https://e.test/card", id: "link" }, [[11, "#t", "Card link"]]], [12, "p", {}, [[13, "#t", "The whole card is the link."]]]]],
  [14, "button", { id: "grow" }, [[15, "#t", "Grow"]]],
  [16, "div", { id: "sc" }, [[17, "div", { style: "height:600px" }, [[18, "#t", "scroller"]]]]],
]]]]]];
const kf = [0, "kf", { epoch: 0, frame: { url: "https://e.test/", title: "T", vp: { w: 800, h: 400, dpr: 1 }, colorScheme: "light", scroll: [0, 0], sheets: [], scrollbars: "classic", tree } }];
const page = `<!doctype html><body style="margin:0"><div id=stage style="width:800px;height:400px"></div>
<script>
// A stubbed stream server: HELLO, the page's keyframe, control granted; inputs are recorded.
const enc = (type, seq, body) => { const out = new Uint8Array(5 + body.length); out[0] = type; new DataView(out.buffer).setUint32(1, seq, true); out.set(body, 5); return out.buffer; };
const json = (v) => new TextEncoder().encode(JSON.stringify(v));
window.__in = [];
window.WebSocket = class { constructor() { this.readyState = 0; setTimeout(() => { this.readyState = 1; this.onopen && this.onopen();
  this.push(enc(1, 0, json({ v: 1, serverTime: Date.now(), seqHead: 1, t0: Date.now(), clientId: 1, canControl: true, meta: null })));
  this.push(enc(2, 1, json(${JSON.stringify(kf)}))); }, 0); }
  send(b) { const u = new Uint8Array(b); const v = (() => { try { return JSON.parse(new TextDecoder().decode(u.subarray(5))); } catch { return null; } })();
    if (u[0] === 0x21) setTimeout(() => this.push(enc(0x22, 0, json({ you: true, holder: 1 }))), 0);
    if (u[0] === 0x20 && v) for (const i of v.in) if (i.k === "mouse" && i.t !== "mouseMoved") window.__in.push(i); }
  close() {} push(d) { this.onmessage && this.onmessage({ data: d }); } };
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
const results = {};
try {
  let list = [];
  for (let i = 0; i < 50 && !list.some((t) => t.type === "page"); i++) { try { list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json(); } catch {} await sleep(200); }
  const ws = new WebSocket(list.find((t) => t.type === "page").webSocketDebuggerUrl); await new Promise((r) => ws.addEventListener("open", r));
  let id = 0; const pending = new Map();
  ws.addEventListener("message", (m) => { const d = JSON.parse(m.data); if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); } });
  const call = (method, params) => new Promise((r) => { const i = ++id; pending.set(i, r); ws.send(JSON.stringify({ id: i, method, params })); setTimeout(() => pending.has(i) && (pending.delete(i), r({ timeout: method })), 5000); });
  const ev = async (e) => (await call("Runtime.evaluate", { expression: e, returnByValue: true })).result?.result?.value;
  for (let i = 0; i < 50 && !(await ev("!!(window.p && p.hasControl() && document.querySelector('#stage iframe')?.contentDocument?.getElementById('sc'))")); i++) {
    if (process.env.DEBUG) console.log(await call("Runtime.evaluate", { expression: "JSON.stringify({ rs: document.readyState, p: !!window.p, c: window.p && p.hasControl(), f: !!document.querySelector('#stage iframe'), dc: !!window.domcast })", returnByValue: true }).then((r) => JSON.stringify(r).slice(0, 300)));
    await sleep(100);
  }
  // Screen points (the iframe sits at the stage's origin): where in each element to press.
  const pt = (sel, fx, fy) => ev(`(() => { const f = document.querySelector('#stage iframe'); const o = f.getBoundingClientRect(); const e = f.contentDocument.querySelector('${sel}'); const b = e.getBoundingClientRect(); return { x: o.left + f.clientLeft + b.left + b.width * ${fx}, y: o.top + f.clientTop + b.top + b.height * ${fy}, bar: e.offsetWidth - e.clientWidth - e.clientLeft * 2 }; })()`);
  const press = async (name, p) => {
    const n = (await ev("__in.length")) || 0;
    await call("Input.dispatchMouseEvent", { type: "mouseMoved", x: p.x, y: p.y });
    await call("Input.dispatchMouseEvent", { type: "mousePressed", x: p.x, y: p.y, button: "left", buttons: 1, clickCount: 1 });
    await call("Input.dispatchMouseEvent", { type: "mouseReleased", x: p.x, y: p.y, button: "left", buttons: 0, clickCount: 1 });
    await sleep(100);
    results[name] = (await ev(`__in.slice(${n}).map((i) => i.t)`)) || [];
  };
  await press("overflowing text", await pt("#ovf", 0.5, 2.2));
  await press("stretched link (card body)", await pt(".card", 0.8, 0.8));
  await press("scaled button near its right edge", await pt("#grow", 0.96, 0.5));
  await press("inside a scroller", await pt("#sc", 0.3, 0.5));
  const bar = await pt("#sc", 1, 0.5);
  results.barWidth = bar.bar;
  if (bar.bar > 0) await press("on a scroller's scrollbar", { x: bar.x - 3 - bar.bar / 2, y: bar.y });
  ws.close();
} finally {
  proc.kill();
  await new Promise((r) => (proc.exitCode !== null ? r() : proc.once("exit", r)));
  try { fs.rmSync(tmp, { recursive: true, force: true }); } catch {}
}
const sent = (k) => JSON.stringify(results[k]) === JSON.stringify(["mousePressed", "mouseReleased"]);
const checks = {
  "a press on overflowing text goes to the page": sent("overflowing text"),
  "a press on a stretched link's card goes to the page": sent("stretched link (card body)"),
  "a press near a scaled button's edge goes to the page": sent("scaled button near its right edge"),
  "a press inside a scroller goes to the page": sent("inside a scroller"),
};
if (results.barWidth > 0) checks["a press on a scrollbar stays the replica's"] = JSON.stringify(results["on a scroller's scrollbar"]) === "[]";
else console.log("note: no classic scrollbar in this Chrome (overlay bars); scrollbar case skipped");
let ok = true;
for (const [k, v] of Object.entries(checks)) { ok &&= v; console.log(`${v ? "ok  " : "FAIL"} ${k}`); }
console.log(JSON.stringify(results));
process.exit(ok ? 0 : 1);
