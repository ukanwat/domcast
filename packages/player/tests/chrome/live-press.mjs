import fs from "node:fs";
// Real-Chrome check that a press in the live replica goes to the page wherever the page would
// take it (jsdom has no layout): on text overflowing its box, on a stretched link's ::after
// (the whole card is the link), near the edge of a scaled-up button. Only a press on a
// scrollbar that is there stays the replica's own (it drags the replica's scroller). The
// viewer holds control over a stubbed WebSocket; the presses it sends are read back.
// (Before: these presses were taken for scrollbar presses and never sent, so the click did
// nothing. Found by the live lab, tools/live-lab.) An inline element (a link in a paragraph,
// a span with a click handler) has no client box at all (clientWidth 0): its presses are the
// page's too. (Before: every press on one was taken for a scrollbar press, e.g. Wikipedia's
// "Welcome to Wikipedia" link never got a press.)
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
#sc{position:absolute;left:400px;top:120px;width:200px;height:100px;overflow-y:scroll;border:3px solid #333}
#hsc{position:absolute;left:400px;top:232px;width:200px;height:20px;overflow-x:scroll;overflow-y:hidden;white-space:nowrap;border:1px solid #333}
#field{position:absolute;left:20px;top:215px;width:120px}
#para{position:absolute;left:620px;top:70px;width:170px;margin:0}#para a{border:1px solid #ccc;padding:0 2px}`;
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[4, "style", {}, [[5, "#t", css]]]]], [6, "body", {}, [
  [7, "div", { id: "ovf" }, [[8, "#t", "Overflowing text that wraps onto a second and a third line below its box"]]],
  [9, "div", { class: "card" }, [[10, "a", { href: "https://e.test/card", id: "link" }, [[11, "#t", "Card link"]]], [12, "p", {}, [[13, "#t", "The whole card is the link."]]]]],
  [14, "button", { id: "grow" }, [[15, "#t", "Grow"]]],
  [16, "div", { id: "sc" }, [[17, "div", { style: "height:600px" }, [[18, "#t", "scroller"]]]]],
  [29, "div", { id: "hsc" }, [[30, "#t", "a long line in a horizontal scroller, wider than its box by far"]]],
  [31, "input", { id: "field", type: "text" }, []],
  [19, "p", { id: "para" }, [[20, "#t", "Read the "], [21, "a", { href: "https://e.test/welcome", id: "inl" }, [[22, "#t", "Welcome"]]], [23, "#t", " page, or "],
    [24, "span", { id: "sp", class: "clicky" }, [[25, "#t", "tap here"]]], [26, "#t", " for a link that wraps: "], [27, "a", { href: "https://e.test/wrap", id: "wrap" }, [[28, "#t", "a long inline link across two lines"]]]]],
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
    if (u[0] === 0x20 && v) for (const i of v.in) if ((i.k === "mouse" && (i.t !== "mouseMoved" || i.buttons)) || i.k === "key") window.__in.push(i); }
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
  const pt = (sel, fx, fy, line = -1) => ev(`(() => { const f = document.querySelector('#stage iframe'); const o = f.getBoundingClientRect(); const e = f.contentDocument.querySelector('${sel}'); const b = ${line} < 0 ? e.getBoundingClientRect() : e.getClientRects()[${line}]; return { x: o.left + f.clientLeft + b.left + b.width * ${fx}, y: o.top + f.clientTop + b.top + b.height * ${fy}, bar: e.offsetWidth - e.clientWidth - e.clientLeft * 2 }; })()`);
  const press = async (name, p) => {
    const n = (await ev("__in.length")) || 0;
    await call("Input.dispatchMouseEvent", { type: "mouseMoved", x: p.x, y: p.y });
    await call("Input.dispatchMouseEvent", { type: "mousePressed", x: p.x, y: p.y, button: "left", buttons: 1, clickCount: 1 });
    await call("Input.dispatchMouseEvent", { type: "mouseReleased", x: p.x, y: p.y, button: "left", buttons: 0, clickCount: 1 });
    await sleep(100);
    results[name] = (await ev(`__in.slice(${n}).map((i) => i.t)`)) || [];
  };
  // A text-selection drag that starts on an inline link: the press, the moves with the button
  // down and the release all go to the page.
  const drag = async (name, a, dx) => {
    const n = (await ev("__in.length")) || 0;
    await call("Input.dispatchMouseEvent", { type: "mouseMoved", x: a.x, y: a.y });
    await call("Input.dispatchMouseEvent", { type: "mousePressed", x: a.x, y: a.y, button: "left", buttons: 1, clickCount: 1 });
    for (let i = 1; i <= 5; i++) { await call("Input.dispatchMouseEvent", { type: "mouseMoved", x: a.x + (dx * i) / 5, y: a.y, button: "left", buttons: 1 }); await sleep(30); }
    await call("Input.dispatchMouseEvent", { type: "mouseReleased", x: a.x + dx, y: a.y, button: "left", buttons: 0, clickCount: 1 });
    await sleep(100);
    results[name] = [...new Set((await ev(`__in.slice(${n}).map((i) => i.t)`)) || [])];
  };
  // A key goes to the page wherever the viewer's focus is (no local UI of the viewer is open):
  // the offscreen keyboard (after a press on a button), the player (after its toolbar), or a
  // replica input whose typing is predicted.
  const key = async (name, k, code, vk) => {
    const n = (await ev("__in.length")) || 0;
    await call("Input.dispatchKeyEvent", { type: "rawKeyDown", key: k, code, windowsVirtualKeyCode: vk });
    await call("Input.dispatchKeyEvent", { type: "keyUp", key: k, code, windowsVirtualKeyCode: vk });
    await sleep(100);
    results[name] = (await ev(`__in.slice(${n}).filter((i) => i.k === "key").map((i) => i.t + ":" + i.key)`)) || [];
  };
  await press("overflowing text", await pt("#ovf", 0.5, 2.2));
  await press("stretched link (card body)", await pt(".card", 0.8, 0.8));
  await press("scaled button near its right edge", await pt("#grow", 0.96, 0.5));
  await press("inside a scroller", await pt("#sc", 0.3, 0.5));
  await press("inline link in a paragraph", await pt("#inl", 0.5, 0.5, 0));
  await press("inline span", await pt("#sp", 0.5, 0.5, 0));
  await press("inline link, its second line", await pt("#wrap", 0.5, 0.5, 1));
  await drag("drag from an inline link", await pt("#inl", 0.2, 0.5, 0), 60);
  await press("press on a button", await pt("#grow", 0.5, 0.5));
  await key("Escape after a press on a button", "Escape", "Escape", 27);
  await ev("document.getElementById('stage').tabIndex = 0, document.getElementById('stage').focus(), 1");
  await key("Escape after focusing the player", "Escape", "Escape", 27);
  await press("press in a text input", await pt("#field", 0.5, 0.5));
  await key("Escape in a replica text input", "Escape", "Escape", 27);
  const hb = await ev(`(() => { const f = document.querySelector('#stage iframe'); const e = f.contentDocument.getElementById('hsc'); const b = e.getBoundingClientRect(); return { x: b.left + b.width / 2, y: b.top + 1 + e.clientHeight + (e.offsetHeight - 2 - e.clientHeight) / 2, bar: e.offsetHeight - 2 - e.clientHeight }; })()`);
  results.hbarHeight = hb.bar;
  if (hb.bar > 0) await press("on a horizontal scrollbar", hb);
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
  "a press on an inline link in a paragraph goes to the page": sent("inline link in a paragraph"),
  "a press on an inline span goes to the page": sent("inline span"),
  "a press on a wrapped inline link's second line goes to the page": sent("inline link, its second line"),
};
const keyed = (k) => JSON.stringify(results[k]) === JSON.stringify(["rawKeyDown:Escape", "keyUp:Escape"]);
checks["a text-selection drag from an inline link goes to the page (press, moves, release)"] = JSON.stringify(results["drag from an inline link"]) === JSON.stringify(["mousePressed", "mouseMoved", "mouseReleased"]);
checks["Escape goes to the page after a press on a button"] = keyed("Escape after a press on a button");
checks["Escape goes to the page after the player is focused"] = keyed("Escape after focusing the player");
checks["Escape goes to the page from a replica text input"] = keyed("Escape in a replica text input");
if (results.hbarHeight > 0) checks["a press on a horizontal scrollbar stays the replica's"] = JSON.stringify(results["on a horizontal scrollbar"]) === "[]";
if (results.barWidth > 0) checks["a press on a scrollbar stays the replica's"] = JSON.stringify(results["on a scroller's scrollbar"]) === "[]";
else console.log("note: no classic scrollbar in this Chrome (overlay bars); scrollbar case skipped");
let ok = true;
for (const [k, v] of Object.entries(checks)) { ok &&= v; console.log(`${v ? "ok  " : "FAIL"} ${k}`); }
console.log(JSON.stringify(results));
process.exit(ok ? 0 : 1);
