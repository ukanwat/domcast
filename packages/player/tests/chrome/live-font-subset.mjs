// Real-Chrome check of platform fonts sent as subsets (domcast-stream's `subset`), against a viewer
// that has the whole file from the start: on every animation frame each text has the width it has
// in the whole font (never one of a fallback), and the final pixels are the same.
//   1. The page comes with a subset; its font is asked for while the stylesheet is on the way.
//   2. Text the subset lacks a character of is held until the larger subset is here.
//   3. A new page whose missing character is off screen is shown without waiting for it.
//   4. A new page whose missing character is on screen waits for it. Then the whole file lands.
//   5. A page left while a larger subset was on its way (the server drops it: nothing for a dead
//      page goes on the link) holds nothing back on the next pages, which do not use that font.
// Run: pnpm build && node tests/chrome/live-font-subset.mjs  (CHROME=path, CHROME_NO_SANDBOX=1 inside
// sandboxes, SUBSET=the built `subset` example of domcast-opt; skipped without it)
import fs from "node:fs"; import os from "node:os"; import path from "node:path"; import crypto from "node:crypto"; import { execFileSync, spawn } from "node:child_process";
const here = path.dirname(new URL(import.meta.url).pathname);
const root = path.join(here, "../../../..");
const P = process.env.PLAYER_LIVE || path.join(here, "../../dist/player-live.min.js");
const SUBSET = process.env.SUBSET || path.join(root, "target/debug/examples/subset");
const fontPath = ["/System/Library/Fonts/Supplemental/Arial.ttf", "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf"].find((p) => fs.existsSync(p));
if (!fontPath || !fs.existsSync(SUBSET)) { console.log("skipped: no font, or no subset tool (cargo build -p domcast-opt --features harfbuzz --example subset)"); process.exit(0); }
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "dc-subset-"));
const whole = fs.readFileSync(fontPath);
const hash = crypto.createHash("sha256").update(whole).digest("hex").slice(0, 16);
const ascii = Array.from({ length: 95 }, (_, i) => String.fromCharCode(32 + i)).join("");
const sub = (chars, name) => { execFileSync(SUBSET, [fontPath, chars, path.join(tmp, name)]); return fs.readFileSync(path.join(tmp, name)); };
const cyr = "ЖдТоШ";
const s1 = sub(ascii, "1.ttf"), s2 = sub(ascii + cyr, "2.ttf"), s3 = sub(ascii + cyr + "Ω", "3.ttf"), s4 = sub(ascii + cyr + "Ωψ", "4.ttf");
const css = "p{font:32px Plat,monospace;margin:8px;white-space:nowrap;display:table}";
const cssHash = crypto.createHash("sha256").update(css).digest("hex").slice(0, 16);
const doc = (epoch, a, b, far = "far") => [epoch * 10, "kf", { epoch, frame: { url: `https://e.test/${epoch}`, title: "T", vp: { w: 700, h: 200, dpr: 1 }, colorScheme: "light", scroll: [0, 0], sheets: [], scrollbars: "hidden",
  fonts: `@font-face{font-family:"Plat";src:url("dcast://a/${hash}");font-weight:400;font-style:normal;font-stretch:100%}`,
  tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[4, "style", {}, [[5, "#t", `dcast://a/${cssHash}`]]]]], [6, "body", {}, [[7, "p", { id: "a" }, [[8, "#t", a]]], [9, "p", { id: "b" }, [[10, "#t", b]]], [11, "p", { style: "margin-top:3000px" }, [[12, "#t", far]]]]]]]]] } }];
const mut = [5, "mut", { epoch: 0, txt: [[10, "AVA Жд То Ш office"]] }];
const plain = (epoch, a) => { const d = doc(epoch, a, "plain"); d[2].frame.fonts = undefined; d[2].frame.tree[3][1][3][0][3] = []; return d; };
const mutPlain = [15, "mut", { epoch: 1, txt: [[10, "plain Ж"]] }];
const S = (x) => JSON.stringify(x);
const page = (mode) => `<!doctype html><meta charset=utf-8><style>body{margin:0}</style><div id=stage style="width:700px;height:200px"></div>
<script>
const enc = (type, seq, body) => { const out = new Uint8Array(5 + body.length); out[0] = type; new DataView(out.buffer).setUint32(1, seq, true); out.set(body, 5); return out.buffer; };
const json = (v) => new TextEncoder().encode(JSON.stringify(v));
const raw = (b64) => Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
const F = { whole: "${whole.toString("base64")}", s1: "${s1.toString("base64")}", s2: "${s2.toString("base64")}", s3: "${s3.toString("base64")}", s4: "${s4.toString("base64")}" };
const asset = (type, head, bytes) => { const h = json({ off: 0, total: bytes.length, ...head }); const p = new Uint8Array(4 + h.length + bytes.length); new DataView(p.buffer).setUint32(0, h.length, true); p.set(h, 4); p.set(bytes, 4 + h.length); return enc(type, 0, p); };
const font = (type, name, sub) => asset(type, { hash: "${hash}", mime: "font/ttf", sub }, raw(F[name]));
window.__wants = [];
window.WebSocket = class { constructor() { this.readyState = 0; setTimeout(() => { this.readyState = 1; this.onopen && this.onopen();
    this.push(enc(1, 0, json({ v: 1, serverTime: Date.now(), seqHead: 0, t0: Date.now(), clientId: 1, canControl: false, meta: null }))); this.push(enc(2, 1, json(${S(doc(0, "AVATAR To Ty office flow", "Second line"))})));
    const sheet = () => { window.__cssAt = performance.now(); this.push(asset(4, { hash: "${cssHash}", mime: "text/css" }, new TextEncoder().encode(${JSON.stringify(css)}))); };
    setTimeout(sheet, 400);
    const live = ${mode === "subset"};
    const at = (ms, f) => setTimeout(() => { f(); }, ms);
    const lacks = (seq, sub, chars) => live && this.push(enc(10, seq, json({ hash: "${hash}", sub, lacks: chars })));
    const bytes = (name, v) => { if (live) { window["__" + name] = performance.now(); this.push(font(4, name, v)); } };
    if (${mode !== "left"}) at(500, () => this.push(live ? font(4, "s1", 1) : font(4, "whole")));
    if (${mode === "left"}) {
      const notice = (seq, sub, chars) => this.push(enc(10, seq, json({ hash: "${hash}", sub, lacks: chars })));
      at(500, () => this.push(font(4, "s1", 1)));
      at(1000, () => { notice(1, 2, "ЖдТоШ"); this.push(enc(3, 2, json([${S(mut)}]))); });
      at(1200, () => this.push(enc(2, 3, json(${S(plain(1, "Next page"))}))));
      at(1700, () => { window.__mutAt = performance.now(); this.push(enc(3, 4, json([${S(mutPlain)}]))); });
      at(2700, () => (window.__done = true));
      return;
    }
    at(1000, () => { lacks(1, 2, "ЖдТоШ"); this.push(enc(3, 2, json([${S(mut)}]))); });
    at(1300, () => bytes("s2", 2));
    at(1800, () => { lacks(2, 3, "Ω"); this.push(enc(2, 3, json(${S(doc(1, "Page three AVA", "Жд", "Ω far below"))}))); });
    at(2700, () => bytes("s3", 3));
    at(3100, () => { lacks(3, 4, "ψ"); this.push(enc(2, 4, json(${S(doc(2, "Page four ψΩ", "Жд office"))}))); });
    at(3600, () => bytes("s4", 4));
    at(4100, () => live && this.push(font(4, "whole")));
    at(4600, () => (window.__done = true)); }, 0); }
  send(b) { const u = new Uint8Array(b); if (u[0] === 0x12) window.__wants.push([performance.now(), JSON.parse(new TextDecoder().decode(u.subarray(5))).want]); } close() {} push(d) { this.onmessage && this.onmessage({ data: d }); } };
</script>
<script>${fs.readFileSync(P, "utf8").replace(/<\/script/g, "<\\/script")}</script>
<script>
(async () => {
  await window.domcast.createLivePlayer(document.getElementById("stage"), { src: "ws://stub", cache: false, fit: "none" });
  const seen = {}, first = {}; let frames = 0;
  const tick = () => {
    const fr = [...document.querySelectorAll("#stage iframe")].find((x) => x.style.visibility !== "hidden");
    const d = fr?.contentDocument;
    if (d?.getElementById("a") && document.getElementById("stage").style.visibility !== "hidden") {
      frames++;
      for (const id of ["a", "b"]) { const t = d.getElementById(id); const k = t.textContent; first[k] ??= performance.now(); (seen[k] ??= []).includes(t.getBoundingClientRect().width) || seen[k].push(t.getBoundingClientRect().width); }
    }
    if (!window.__done) return requestAnimationFrame(tick);
    const loaded = [...d.fonts].length; const srcs = [...d.styleSheets].flatMap((s) => [...s.cssRules]).filter((r) => r.constructor.name === "CSSFontFaceRule").length;
    document.title = "RESULT " + JSON.stringify({ seen, first, mutAt: window.__mutAt, s2: window.__s2, s3: window.__s3, s4: window.__s4, frames, faces: srcs, loaded, cssAt: window.__cssAt, wantAt: window.__wants.find((w) => w[1].includes("${hash}"))?.[0] ?? null });
  };
  requestAnimationFrame(tick);
})().catch((e) => document.title = "ERR " + e);
</script>`;
const chrome = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const run = async (mode, port) => {
  fs.writeFileSync(path.join(tmp, `${mode}.html`), page(mode));
  const args = ["--headless=new", "--mute-audio", "--incognito", "--disable-gpu", "--no-first-run", `--user-data-dir=${tmp}/prof-${mode}`, "--window-size=700,300", `--remote-debugging-port=${port}`, `file://${tmp}/${mode}.html`];
  if (process.env.CHROME_NO_SANDBOX) args.unshift("--no-sandbox");
  const proc = spawn(chrome, args, { stdio: "ignore" });
  try {
    let t;
    for (let i = 0; i < 75 && !t; i++) { try { t = (await (await fetch(`http://127.0.0.1:${port}/json/list`)).json()).find((x) => x.type === "page" && x.url.startsWith("file:")); } catch {} if (!t) await sleep(200); }
    const ws = new WebSocket(t.webSocketDebuggerUrl); await new Promise((r) => ws.addEventListener("open", r));
    let id = 0; const pending = new Map();
    ws.addEventListener("message", (m) => { const d = JSON.parse(m.data); pending.get(d.id)?.(d.result); pending.delete(d.id); });
    const call = (method, params = {}) => new Promise((r) => { pending.set(++id, r); ws.send(JSON.stringify({ id, method, params })); });
    let title = "";
    for (let i = 0; i < 150 && !/^(RESULT|ERR)/.test(title); i++) { await sleep(100); title = (await call("Runtime.evaluate", { expression: "document.title" }))?.result?.value || ""; }
    if (!title.startsWith("RESULT ")) throw new Error(`${mode}: no result: ${title}`);
    const png = (await call("Page.captureScreenshot", { format: "png" })).data;
    fs.writeFileSync(path.join(tmp, `${mode}.png`), Buffer.from(png, "base64"));
    ws.close();
    return { ...JSON.parse(title.slice(7)), png };
  } finally { proc.kill(); }
};
const port = 9200 + Math.floor(Math.random() * 200);
const [s, w, l] = await Promise.all([run("subset", port), run("whole", port + 200), run("left", port + 400)]);
const checks = {
  "each text has one width from its first frame to its last": Object.values(s.seen).every((v) => v.length === 1) && Object.keys(s.seen).length === 7,
  "the widths are the whole font's": JSON.stringify(s.seen) === JSON.stringify(w.seen),
  "the pixels are the whole font's": s.png === w.png,
  "new text waits for the subset that has its characters": s.first["AVA Жд То Ш office"] >= s.s2,
  "a new page is not held for a character off screen": s.first["Page three AVA"] < s.s3 - 400,
  "a new page waits for a character on screen, and no longer": s.first["Page four ψΩ"] >= s.s4 && s.first["Page four ψΩ"] < s.s4 + 400,
  "a font of the page left holds nothing back on the next": l.first["plain Ж"] < l.mutAt + 400,
  "the replaced faces are gone": s.faces === 1 && s.loaded === 1,
  "the font is asked for while the stylesheet is on the way": s.wantAt !== null && s.wantAt < s.cssAt,
};
let ok = true;
for (const [k, v] of Object.entries(checks)) { ok &&= v; console.log(`${v ? "ok  " : "FAIL"} ${k}`); }
console.log(JSON.stringify({ sizes: [whole.length, s1.length, s2.length], subset: { ...s, png: undefined }, whole: w.seen, left: { ...l, png: undefined }, shots: tmp }));
process.exit(ok ? 0 : 1);
