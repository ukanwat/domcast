import fs from "node:fs";
// Real-Chrome check that the live viewer's first paint waits only for the fonts of the text it
// shows, as the page's own first paint did: a new document whose stylesheet has faces for the
// text on screen (its bytes come at 300 ms), for another script (never) and for text below the
// fold (at 3 s),
// is shown once the first is in, not when the second lands; the second swaps in later, as a
// browser's fonts do. The viewer is fed by a stubbed WebSocket.
// Run: pnpm build && node tests/chrome/live-first-paint.mjs  (CHROME=path, FONT=a .ttf, CHROME_NO_SANDBOX=1 inside sandboxes)
import { execFileSync } from "node:child_process"; import os from "node:os"; import path from "node:path"; import crypto from "node:crypto";
const here = path.dirname(new URL(import.meta.url).pathname);
const P = process.env.PLAYER_LIVE || path.join(here, "../../dist/player-live.min.js");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "dc-fonts-"));
const fontPath = [process.env.FONT, "/System/Library/Fonts/Supplemental/Andale Mono.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf"].find((p) => p && fs.existsSync(p));
if (!fontPath) { console.log("skipped: no .ttf font found (set FONT)"); process.exit(0); }
const font = fs.readFileSync(fontPath);
const hash = crypto.createHash("sha256").update(font).digest("hex").slice(0, 16);
// The second face: other bytes (a trailing byte), another hash.
const font2 = Buffer.concat([font, Buffer.from([0])]);
const hash2 = crypto.createHash("sha256").update(font2).digest("hex").slice(0, 16);
// A subset of the same family for another script (its bytes never come): the text on screen is
// Latin, so a browser never loads it, and the first paint does not wait for it.
const hash3 = crypto.createHash("sha256").update(Buffer.concat([font, Buffer.from([0, 0])])).digest("hex").slice(0, 16);
const css = `@font-face{font-family:Probe;font-weight:400;font-style:normal;src:url(dcast://a/${hash3}) format("truetype");unicode-range:U+0400-045F}@font-face{font-family:Probe;font-weight:400;font-style:normal;src:url(dcast://a/${hash}) format("truetype");unicode-range:U+0-FF}@font-face{font-family:Below;src:url(dcast://a/${hash2}) format("truetype")}#t{font:400 40px Probe,serif;white-space:nowrap;display:inline-block}#below{position:absolute;top:2000px;font:20px Below,serif}`;
const kf = [0, "kf", { epoch: 0, frame: { url: "https://e.test/", title: "T", vp: { w: 800, h: 400, dpr: 1 }, colorScheme: "light", scroll: [0, 0], sheets: [], scrollbars: "hidden",
  tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[4, "style", {}, [[5, "#t", css]]]]], [6, "body", {}, [[7, "span", { id: "t" }, [[8, "#t", "Reject all, Accept all"]]], [9, "p", { id: "below" }, [[10, "#t", "Footer text"]]]]]]]]] } }];
const page = `<!doctype html><div id=stage style="width:800px;height:400px"></div>
<script>
// A stubbed stream server: HELLO and the page's keyframe at once, the font's bytes 1.5 s later.
const enc = (type, seq, body) => { const out = new Uint8Array(5 + body.length); out[0] = type; new DataView(out.buffer).setUint32(1, seq, true); out.set(body, 5); return out.buffer; };
const json = (v) => new TextEncoder().encode(JSON.stringify(v));
const fontB64 = "${font.toString("base64")}";
const font2B64 = "${font2.toString("base64")}";
window.WebSocket = class { constructor() { this.readyState = 0; setTimeout(() => { this.readyState = 1; this.onopen && this.onopen(); this.push(enc(1, 0, json({ v: 1, serverTime: Date.now(), seqHead: 1, t0: Date.now(), clientId: 1, canControl: false, meta: null }))); this.push(enc(2, 1, json(${JSON.stringify(kf)}))); window.__kfAt = performance.now();
  const send = (b64, h, at) => { const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0)); const head = json({ hash: h, mime: "font/ttf", off: 0, total: bytes.length }); const p = new Uint8Array(4 + head.length + bytes.length); new DataView(p.buffer).setUint32(0, head.length, true); p.set(head, 4); p.set(bytes, 4 + head.length); window[at] = performance.now(); this.push(enc(4, 0, p)); };
  setTimeout(() => send(fontB64, "${hash}", "__fontAt"), 300);
  setTimeout(() => send(font2B64, "${hash2}", "__font2At"), 3000); }, 0); }
  send() {} close() {} push(d) { this.onmessage && this.onmessage({ data: d }); } };
</script>
<script>${fs.readFileSync(P, "utf8").replace(/<\/script/g, "<\\/script")}</script>
<script>
(async () => {
  const p = await window.domcast.createLivePlayer(document.getElementById("stage"), { src: "ws://stub", cache: false, fit: "none" });
  // Watch every frame: when is the replica first shown, and how wide is the text then.
  let shownAt = null, widthAtShow = null, unstyledShown = 0;
  const f = () => [...document.querySelectorAll("#stage iframe")].find((x) => x.style.visibility !== "hidden");
  const tick = () => {
    const fr = f(); const d = fr && fr.contentDocument; const t = d && d.getElementById("t");
    const shown = fr && fr.style.visibility !== "hidden" && document.getElementById("stage").style.visibility !== "hidden" && t;
    if (shown && shownAt === null) { shownAt = performance.now(); widthAtShow = t.getBoundingClientRect().width; if (!window.__fontAt) unstyledShown++; }
    if (shownAt === null || performance.now() - Math.max(shownAt, window.__font2At || 1e12) < 300) requestAnimationFrame(tick);
    else { const finalWidth = t.getBoundingClientRect().width; document.title = "RESULT " + JSON.stringify({ kfAt: window.__kfAt, fontAt: window.__fontAt, font2At: window.__font2At, shownAt, widthAtShow, finalWidth, unstyledShown, loaded: [...d.fonts].filter((x) => x.status === "loaded").map((x) => x.family) }); }
  };
  requestAnimationFrame(tick);
})().catch((e) => document.title = "ERR " + e);
</script>`;
fs.writeFileSync(path.join(tmp, "page.html"), page);
const chrome = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
// Real time (the viewer's frame loop does not run under a virtual time budget): drive Chrome
// over CDP and wait for the page's result.
const { spawn } = await import("node:child_process");
const port = 9700 + Math.floor(Math.random() * 200);
const args = ["--headless=new", "--disable-gpu", "--no-first-run", `--user-data-dir=${tmp}/prof`, "--window-size=800,400", `--remote-debugging-port=${port}`, `file://${tmp}/page.html`];
if (process.env.CHROME_NO_SANDBOX) args.unshift("--no-sandbox");
const proc = spawn(chrome, args, { stdio: "ignore" });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let title = "";
try {
  let list = [];
  for (let i = 0; i < 50 && !list.some((t) => t.type === "page"); i++) { try { list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json(); } catch {} await sleep(200); }
  const ws = new WebSocket(list.find((t) => t.type === "page").webSocketDebuggerUrl); await new Promise((r) => ws.addEventListener("open", r));
  let id = 0; const pending = new Map();
  ws.addEventListener("message", (m) => { const d = JSON.parse(m.data); if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); } });
  const ev = (e) => new Promise((r) => { const i = ++id; pending.set(i, (d) => r(d.result?.result?.value)); ws.send(JSON.stringify({ id: i, method: "Runtime.evaluate", params: { expression: e, returnByValue: true } })); });
  for (let i = 0; i < 150 && !/^(RESULT|ERR)/.test(title); i++) { await sleep(100); title = (await ev("document.title")) || ""; }
  ws.close();
} finally { proc.kill(); }
const m = title.match(/^RESULT (.*)$/); if (!m) { console.error("no result:", title); process.exit(1); }
const r = JSON.parse(m[1]);
const checks = {
  "not shown before the on-screen font's bytes arrived": r.unstyledShown === 0 && r.shownAt >= r.fontAt,
  "shown within 500 ms of the on-screen font, not held for the one below the fold": r.shownAt - r.fontAt <= 500 && r.shownAt < r.font2At,
  "the first paint has the final text width (the font is in)": Math.abs(r.widthAtShow - r.finalWidth) <= 1,
  "both faces end up loaded": r.loaded.includes("Probe") && r.loaded.includes("Below"),
};
let ok = true;
for (const [k, v] of Object.entries(checks)) { ok &&= v; console.log(`${v ? "ok  " : "FAIL"} ${k}`); }
console.log(JSON.stringify(r));
process.exit(ok ? 0 : 1);
