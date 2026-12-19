import fs from "node:fs";
// Real-Chrome check that the viewer's own pointer state runs the page's CSS transitions in the
// live replica, as Chrome fades a hover, while the page's recorded changes still show at once
// (jsdom has no transitions). A button with `transition: background .3s linear` is hovered:
// sampled every frame, its background passes through in-between colours and reaches the hover
// colour after ~300 ms, also while page frames keep arriving. Another element whose class the
// page changes runs its transition too, as it does in Chrome on the page (the replica's CSS
// engine runs every transition natively: the page's changes and the viewer's pointer alike).
// (Before: the replica ran no transitions at all, so a hover snapped where Chrome fades.)
// The page's frames are changes (ticks, a platform-font restate), and one RTT after the hover the
// page's own recorded transition for it arrives (the remote is hovered too), after the viewer's
// has ended: the replica's hover holds, it does not fade in again. (Before: since live loads
// media.min.js mid-stream, that recorded transition was replayed after the local one ended: the
// hover went back to white and faded in a second time. Found by the live lab on main bbc919d.)
// Run: pnpm build && node tests/chrome/live-hover-transition.mjs  (CHROME=path, PLAYER=other player-live.min.js, CHROME_NO_SANDBOX=1 inside sandboxes)
import os from "node:os"; import path from "node:path"; import { spawn } from "node:child_process";
const here = path.dirname(new URL(import.meta.url).pathname);
const P = process.env.PLAYER || path.join(here, "../../dist/player-live.min.js");
const M = process.env.MEDIA || path.join(here, "../../dist/media.min.js");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "dc-hovertr-"));
const css = `body{margin:0}
#b{position:absolute;left:100px;top:100px;width:200px;height:60px;border:0;background:rgb(255,255,255);transition:background .3s linear}
#b:hover{background:rgb(0,0,255)}
#r{position:absolute;left:400px;top:100px;width:100px;height:60px;background:rgb(0,255,0);transition:background .3s linear}
#r.on{background:rgb(255,0,0)}`;
// The page's own hover transition on #b comes recorded too (the remote is hovered as well): it
// must not run on top of the viewer's own (no double transition). (Frame 1's is unrelated: it
// makes the player load media.min.js.)
const kf = (n, on) => [n * 50, "kf", { epoch: 0, frame: { url: "https://e.test/", title: "T", vp: { w: 800, h: 400, dpr: 1 }, colorScheme: "light", scroll: [0, 0], sheets: [], scrollbars: "hidden",
  trans: n === 1 ? [{ id: 9, p: "opacity", t: 0, d: 1, from: "1", to: "1" }] : [{ id: 7, p: "backgroundColor", t: 100, d: 300, from: "rgb(255, 255, 255)", to: "rgb(0, 0, 255)" }],
  tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[4, "style", {}, [[5, "#t", css]]]]], [6, "body", {}, [
    [7, "button", { id: "b" }, [[8, "#t", "Hover me"]]],
    [9, "div", on ? { id: "r", class: "on" } : { id: "r" }, []],
    [10, "p", { id: "tick", style: "position:absolute;top:300px" }, [[11, "#t", `tick ${n}`]]],
  ]]]]]] } }];
const page = `<!doctype html><body style="margin:0"><div id=stage style="width:800px;height:400px"></div>
<script>
const enc = (type, seq, body) => { const out = new Uint8Array(5 + body.length); out[0] = type; new DataView(out.buffer).setUint32(1, seq, true); out.set(body, 5); return out.buffer; };
const json = (v) => new TextEncoder().encode(JSON.stringify(v));
const css = ${JSON.stringify(css)};
const kf = ${kf.toString()};
let seq = 1;
window.WebSocket = class { constructor() { window.__ws = this; this.readyState = 0; setTimeout(() => { this.readyState = 1; this.onopen && this.onopen();
  this.push(enc(1, 0, json({ v: 1, serverTime: Date.now(), seqHead: 1, t0: Date.now(), clientId: 1, canControl: true, meta: null })));
  this.push(enc(2, seq, json(kf(1, false)))); }, 0); }
  send(b) { const u = new Uint8Array(b); if (u[0] === 0x21) setTimeout(() => this.push(enc(0x22, 0, json({ you: true, holder: 1 }))), 0); }
  close() {} push(d) { this.onmessage && this.onmessage({ data: d }); } };
// The page's next change (it ticks; \`on\`: the page sets #r's class; \`fonts\`: its platform
// fonts restated; \`tr\`: the page's own recorded transitions starting now).
window.__frame = (n, on, more = {}) => __ws.push(enc(3, ++seq, json([[n * 50, "mut", { epoch: 0, txt: [[11, "tick " + n]], ...(on ? { attr: [[9, "class", "on"]] } : {}), ...more }]])));
// Every frame for \`ms\`: each element's background in the document shown, ms after the start.
window.__sample = (ms) => { const out = (window.__samples = []); const t0 = (window.__t0 = performance.now());
  const f = () => { const t = performance.now() - t0; const d = [...document.querySelectorAll('#stage iframe')].find((x) => x.style.visibility !== 'hidden').contentDocument; const b = d.getElementById('b'); out.push([Math.round(t), getComputedStyle(b).backgroundColor, getComputedStyle(d.getElementById('r')).backgroundColor, b.getAnimations().filter((a) => !("transitionProperty" in a)).length]); if (t < ms) requestAnimationFrame(f); }; f(); };
</script>
<script>${fs.readFileSync(M, "utf8").replace(/<\/script/g, "<\\/script")}</script>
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
let s = [];
try {
  let list = [];
  for (let i = 0; i < 50 && !list.some((t) => t.type === "page"); i++) { try { list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json(); } catch {} await sleep(200); }
  const ws = new WebSocket(list.find((t) => t.type === "page").webSocketDebuggerUrl); await new Promise((r) => ws.addEventListener("open", r));
  let id = 0; const pending = new Map();
  ws.addEventListener("message", (m) => { const d = JSON.parse(m.data); if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); } });
  const call = (method, params) => new Promise((r) => { const i = ++id; pending.set(i, r); ws.send(JSON.stringify({ id: i, method, params })); setTimeout(() => pending.has(i) && (pending.delete(i), r({ timeout: method })), 5000); });
  const ev = async (e) => (await call("Runtime.evaluate", { expression: e, returnByValue: true })).result?.result?.value;
  for (let i = 0; i < 50 && !(await ev("!!(window.p && p.hasControl() && document.querySelector('#stage iframe')?.contentDocument?.getElementById('b'))")); i++) await sleep(100);
  await call("Input.dispatchMouseEvent", { type: "mouseMoved", x: 20, y: 20 });
  await sleep(200);
  await ev("__sample(1000)");
  await call("Input.dispatchMouseEvent", { type: "mouseMoved", x: 200, y: 130 });
  // Page frames during the fade: it ticks at 60 ms, restates its platform fonts at 120 ms, then
  // sets #r's class at 180 ms. At 450 ms (the viewer's fade has ended) the page's own recorded
  // hover transition for #b arrives, starting at that frame's time, as one RTT late.
  await sleep(60); await ev("__frame(2, false)");
  await sleep(60); await ev(`__frame(3, false, { fonts: "@font-face{font-family:'Lab Sans';src:local('Arial')}" })`);
  await sleep(60); await ev("__frame(4, true); window.__onAt = performance.now()");
  await sleep(270); await ev(`__frame(5, true, { tr: [{ id: 7, p: "backgroundColor", t: 250, d: 300, from: "rgb(255, 255, 255)", to: "rgb(0, 0, 255)" }] }); window.__echoAt = performance.now()`);
  await sleep(650);
  const r = await call("Runtime.evaluate", { expression: "JSON.stringify({ s: __samples, onAt: Math.round(__onAt - __t0), echoAt: Math.round(__echoAt - __t0), media: !!window.domcastMedia })", returnByValue: true });
  if (!r.result?.result?.value) console.error("no samples:", JSON.stringify(r).slice(0, 400));
  s = JSON.parse(r.result?.result?.value || "{}");
  ws.close();
} finally {
  proc.kill();
  await new Promise((r) => (proc.exitCode !== null ? r() : proc.once("exit", r)));
  try { fs.rmSync(tmp, { recursive: true, force: true }); } catch {}
}
const rgb = (c) => (c.match(/\d+/g) || []).map(Number);
const samples = s.s || [];
const blue = (c) => { const [r, g, b] = rgb(c); return r === 0 && g === 0 && b === 255; };
const white = (c) => { const [r, g, b] = rgb(c); return r === 255 && g === 255 && b === 255; };
const between = samples.filter(([, b]) => !blue(b) && !white(b));
const firstBlue = samples.find(([, b]) => blue(b));
const mid = samples.find(([t]) => t >= 120 && t <= 220);
// #r: the page's change transitions natively from when it is applied: green until then, in-between
// colours, red once its 300 ms have passed.
const green = (c) => { const [R, G, B] = rgb(c); return R === 0 && G === 255 && B === 0; };
const red = (c) => { const [R, G, B] = rgb(c); return R === 255 && G === 0 && B === 0; };
const rBetween = samples.filter(([, , r]) => !green(r) && !red(r));
const rRedAt = samples.find(([, , r]) => red(r))?.[0];
const checks = {
  "the hover fades: in-between colours over several frames": between.length >= 2,
  "mid-transition (~150 ms) the colour is in between": !!mid && !blue(mid[1]) && !white(mid[1]),
  "the hover colour is reached after the transition (~300 ms)": !!firstBlue && firstBlue[0] >= 250 && firstBlue[0] <= 500,
  "page frames during the fade do not cut it short": !!firstBlue && firstBlue[0] >= 250,
  "the page's own change runs its transition natively (in-between colours, from when it lands)": rBetween.length >= 1 && samples.every(([t, , r]) => t >= s.onAt - 5 || green(r)),
  "the page's change ends after its transition (~300 ms), not cut short by later frames": rRedAt !== undefined && rRedAt >= s.onAt + 250 && rRedAt <= s.onAt + 700,
  "the hover holds after the fade": samples.length > 0 && blue(samples[samples.length - 1][1]),
  "the page's recorded transition arriving after the fade does not fade the hover in again": !!firstBlue && s.echoAt > firstBlue[0] && samples.filter(([t]) => t >= firstBlue[0]).every(([, b]) => blue(b)),
  "the page's recorded transition never runs on top of the viewer's (no double transition)": samples.length > 0 && samples.every((x) => x[3] === 0),
  "media.min.js was loaded (the recorded path is exercised)": !!s.media,
};
let ok = true;
for (const [k, v] of Object.entries(checks)) { ok &&= v; console.log(`${v ? "ok  " : "FAIL"} ${k}`); }
console.log(JSON.stringify(samples.filter((_, i) => i % 3 === 0).map(([t, b, r]) => [t, rgb(b).join(","), rgb(r).join(",")])));
process.exit(ok ? 0 : 1);
