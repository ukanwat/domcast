// domcast live lab driver (Mac). Runs the scripted session (script.mjs) in a muted headless
// Chrome, either against the site directly ("real") or through `domcast live` ("live"), and
// records every screencast frame (full size), every input's wall time, each step's region and
// the page's DOM checkpoint (window.__lab(): the page itself in real mode, the remote page via
// the probe in live mode). score.py compares two runs.
// usage:
//   node lab.mjs live <viewerUrl> <probeUrl> <outDir> [remoteSiteUrl=http://localhost:8080/]
//   node lab.mjs real <siteUrl> <outDir> <w> <h>
import { spawn } from "node:child_process";
import { mkdirSync, writeFileSync, appendFileSync, rmSync } from "node:fs";
import { script } from "./script.mjs";
const mode = process.argv[2];
const args = process.argv.slice(3);
const live = mode === "live";
const [target, probe, out] = live ? args : [args[0], null, args[1]];
const remoteSite = live ? args[3] || "http://localhost:8080/" : null;
let [W, H] = live ? [1280, 860] : [+args[2], +args[3]];
rmSync(out, { recursive: true, force: true });
mkdirSync(`${out}/frames`, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const J = (f, o) => appendFileSync(`${out}/${f}`, JSON.stringify(o) + "\n");
const port = 9500 + (live ? 1 : 2) + Math.floor(Math.random() * 40) * 2;
const prof = `/tmp/dc-lab-${port}`;
// NO SOUND on the Mac: --mute-audio always.
const chrome = spawn("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", ["--headless=new", "--disable-features=OptimizationGuideModelDownloading,OptimizationHintsFetching,OptimizationTargetPrediction,OptimizationHints", "--incognito", "--no-sandbox", "--hide-scrollbars", "--mute-audio", "--disable-background-timer-throttling", `--remote-debugging-port=${port}`, `--user-data-dir=${prof}`, `--window-size=${W},${H}`, "about:blank"], { stdio: "ignore" });
const kill = () => { try { chrome.kill("SIGKILL"); } catch {} rmSync(prof, { recursive: true, force: true }); };
process.on("exit", kill);
process.on("SIGINT", () => process.exit(1));
const fail = setTimeout(() => { console.error("lab: timed out"); process.exit(2); }, 8 * 60_000);
let ws;
try {
  let list;
  for (let i = 0; i < 50; i++) { try { list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json(); if (list.length) break; } catch {} await sleep(200); }
  ws = new WebSocket(list.find((t) => t.type === "page").webSocketDebuggerUrl);
  await new Promise((r) => ws.addEventListener("open", r));
  let id = 0, nf = 0;
  const pending = new Map();
  ws.addEventListener("message", (m) => {
    const d = JSON.parse(m.data);
    if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); return; }
    if (d.method === "Page.screencastFrame") {
      ws.send(JSON.stringify({ id: ++id, method: "Page.screencastFrameAck", params: { sessionId: d.params.sessionId } }));
      const f = `frames/${String(nf++).padStart(6, "0")}.jpg`;
      writeFileSync(`${out}/${f}`, Buffer.from(d.params.data, "base64"));
      J("frames.jsonl", { f, ts: d.params.metadata.timestamp * 1000, recv: Date.now(), w: d.params.metadata.deviceWidth, h: d.params.metadata.deviceHeight, oy: d.params.metadata.offsetTop });
    }
    if (d.method === "Runtime.exceptionThrown") J("console.jsonl", { t: Date.now(), text: d.params.exceptionDetails?.exception?.description || d.params.exceptionDetails?.text });
    if (d.method === "Runtime.consoleAPICalled" && /error|warn/.test(d.params.type)) J("console.jsonl", { t: Date.now(), text: (d.params.args || []).map((a) => a.value ?? a.description ?? "").join(" ").slice(0, 400) });
  });
  const call = (method, params = {}) => new Promise((r) => { const i = ++id; pending.set(i, r); ws.send(JSON.stringify({ id: i, method, params })); });
  const ev = async (expr) => { const r = await call("Runtime.evaluate", { expression: expr, returnByValue: true, awaitPromise: true }); return r.result?.result?.value; };
  const until = async (expr, ms = 20000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await ev(expr)) return true; } catch {} await sleep(50); } return false; };
  await call("Page.enable");
  await call("Runtime.enable");
  await call("Emulation.setDeviceMetricsOverride", { width: W, height: H, deviceScaleFactor: 1, mobile: false });

  // Clock offset to the sandbox (live): sandbox = mac + off, from the fastest of 7 round trips.
  let clock = null;
  if (live) for (let i = 0; i < 7; i++) { const a = Date.now(); const r = await (await fetch(`${probe}/time`)).json(); const b = Date.now(); if (!clock || b - a < clock.rtt) clock = { rtt: b - a, off: r.t - (a + b) / 2 }; }
  // The page's document (the replica in live) and where its viewport sits on screen.
  const HELPERS = live
    ? `window.__F = () => document.querySelector('#stage iframe'); window.__D = () => __F() && __F().contentDocument;
       window.__off = () => { const f = __F(); const r = f.getBoundingClientRect(); return { l: r.left + f.clientLeft, t: r.top + f.clientTop, k: r.width / f.offsetWidth, w: f.clientWidth, h: f.clientHeight }; };`
    : `window.__D = () => document; window.__off = () => ({ l: 0, t: 0, k: 1, w: innerWidth, h: innerHeight });`;
  const COMMON = `${HELPERS}
    window.__rect = (sels) => { const d = __D(); let u = null; for (const s of sels) for (const e of s === ':viewport' ? [null] : d.querySelectorAll(s)) { const b = e ? e.getBoundingClientRect() : { left: 0, top: 0, right: d.documentElement.clientWidth, bottom: d.documentElement.clientHeight, width: 1, height: 1 }; if (b.width <= 0 || b.height <= 0) continue; u = u ? { l: Math.min(u.l, b.left), t: Math.min(u.t, b.top), r: Math.max(u.r, b.right), b: Math.max(u.b, b.bottom) } : { l: b.left, t: b.top, r: b.right, b: b.bottom }; } return u; };
    window.__at = (sel, fx = 0.5, fy = 0.5) => { const e = __D().querySelector(sel); if (!e) return null; const b = e.getBoundingClientRect(); const o = __off(); return { x: o.l + (b.left + b.width * fx) * o.k, y: o.t + (b.top + b.height * fy) * o.k }; };
    1`;
  // Both webfaces loaded (a document that does not use one yet would not fetch it).
  const FONTS = "Promise.all([document.fonts.load('16px LabSans'), document.fonts.load('16px LabMono')]).then(() => document.fonts.ready).then(() => 1)";
  let off = { l: 0, t: 0, k: 1, w: W, h: H };
  if (live) {
    await call("Page.navigate", { url: target });
    if (!(await until("window.p && p.hasControl()", 40000))) throw new Error("no control");
    await ev(COMMON);
    await ev(`p.navigate(${JSON.stringify(remoteSite)})`);
    if (!(await until(`(() => { const d = __D(); return d && d.querySelector('#count') && document.querySelector('#stage iframe').style.visibility !== 'hidden'; })()`, 30000))) throw new Error("site did not load in the replica");
    await sleep(1500);
    off = await ev("__off()");
  } else {
    await call("Page.navigate", { url: target });
    await until("document.querySelector('#count')", 30000);
    await ev(FONTS);
    await ev(COMMON);
    await sleep(800);
  }
  writeFileSync(`${out}/meta.json`, JSON.stringify({ mode, W, H, off, clock, target, at: Date.now() }, null, 1));
  // Frames at full size, every frame the compositor produces.
  await call("Page.startScreencast", { format: "jpeg", quality: 85, everyNthFrame: 1 });
  await sleep(500);

  // ---- the input API the script uses (page CSS px → screen px) ----
  let pos = { x: off.l + 640 * off.k, y: off.t + 500 * off.k };
  const inputs = [];
  const mouse = async (type, x, y, extra = {}) => {
    const t = Date.now();
    await call("Input.dispatchMouseEvent", { type, x, y, button: "none", ...extra });
    inputs.push({ t, type, x, y });
    return t;
  };
  const at = async (sel, fx, fy) => { const p = await ev(`__at(${JSON.stringify(sel)}, ${fx ?? 0.5}, ${fy ?? 0.5})`); if (!p) throw new Error(`no element ${sel}`); return p; };
  const pageXY = (x, y) => ({ x: off.l + x * off.k, y: off.t + y * off.k });
  // A pointer path: eased moves every 16 ms (a 60 Hz mouse), as a hand moves.
  // Returns the time of the move that crosses into `box` (or out of it, `inside` false): when
  // hover begins (or ends), not the end of the path.
  const moveTo = async (p, ms = 250, box = null, inside = true) => {
    const n = Math.max(2, Math.round(ms / 16));
    const from = { ...pos };
    let t = 0, cross = 0;
    for (let i = 1; i <= n; i++) {
      const s = i / n, e = s < 0.5 ? 2 * s * s : 1 - (-2 * s + 2) ** 2 / 2;
      const x = from.x + (p.x - from.x) * e, y = from.y + (p.y - from.y) * e;
      t = await mouse("mouseMoved", x, y);
      if (box && !cross && (x >= box.l && x < box.r && y >= box.t && y < box.b) === inside) cross = t;
      await sleep(16);
    }
    pos = { x: p.x, y: p.y };
    return cross || t;
  };
  const api = {
    sleep,
    at,
    pageXY,
    moveTo,
    hover: async (sel, ms = 250, fx, fy) => moveTo(await at(sel, fx, fy), ms, await ev(`(() => { const r = __rect([${JSON.stringify(sel)}]); const o = __off(); return r && { l: o.l + r.l * o.k, t: o.t + r.t * o.k, r: o.l + r.r * o.k, b: o.t + r.b * o.k }; })()`)),
    /** Moves to page point (x, y), timed from leaving the boxes of `sels`. */
    leave: async (x, y, sels, ms = 250) => moveTo(pageXY(x, y), ms, await ev(`(() => { const r = __rect(${JSON.stringify(sels)}); const o = __off(); return r && { l: o.l + r.l * o.k, t: o.t + r.t * o.k, r: o.l + r.r * o.k, b: o.t + r.b * o.k }; })()`), false),
    press: async () => mouse("mousePressed", pos.x, pos.y, { button: "left", buttons: 1, clickCount: 1 }),
    release: async () => mouse("mouseReleased", pos.x, pos.y, { button: "left", buttons: 0, clickCount: 1 }),
    click: async (sel, ms = 250) => {
      if (sel) await moveTo(await at(sel), ms);
      await sleep(120);
      const t = await api.press();
      await sleep(90);
      const r = await api.release();
      return { press: t, release: r };
    },
    key: async (key, code, vk, text) => {
      const t = Date.now();
      await call("Input.dispatchKeyEvent", { type: text ? "keyDown" : "rawKeyDown", key, code, windowsVirtualKeyCode: vk, ...(text ? { text, unmodifiedText: text } : {}) });
      await sleep(40);
      await call("Input.dispatchKeyEvent", { type: "keyUp", key, code, windowsVirtualKeyCode: vk });
      return t;
    },
    type: async (str, gap = 110) => {
      let first = 0;
      for (const ch of str) {
        const up = ch.toUpperCase();
        const k = ch === " " ? ["Space", 32] : [`Key${up}`, up.charCodeAt(0)];
        const t = await api.key(ch, k[0], k[1], ch);
        first ||= t;
        await sleep(gap - 40);
      }
      return first;
    },
    wheel: async (dy, n = 30) => {
      let first = 0;
      const prof = Array.from({ length: n }, (_, i) => (i < 5 ? (i + 1) / 5 : Math.exp(-(i - 5) / 8)));
      const sum = prof.reduce((a, b) => a + b, 0);
      for (const f of prof) {
        const t = Date.now();
        await call("Input.dispatchMouseEvent", { type: "mouseWheel", x: pos.x, y: pos.y, deltaX: 0, deltaY: (dy * f) / sum });
        first ||= t;
        await sleep(16);
      }
      return first;
    },
    back: async () => {
      const t = Date.now();
      if (live) await ev("p.back()");
      else { const h = await call("Page.getNavigationHistory"); const e = h.result.entries[h.result.currentIndex - 1]; if (e) await call("Page.navigateToHistoryEntry", { entryId: e.id }); }
      return t;
    },
    ready: async (sel, ms = 15000) => {
      const ok = await until(`(() => { try { const d = __D(); return !!(d && d.querySelector(${JSON.stringify(sel)}) && (d.fonts ? d.fonts.status === 'loaded' : true)); } catch { return false; } })()`, ms);
      if (!live) await ev(COMMON), await ev(FONTS);
      return ok;
    },
    rect: (sels) => ev(`__rect(${JSON.stringify(sels)})`),
    /** An element's box inside the page's #frame (frame CSS px, the frame's scale is 1). */
    frameRect: (sel) => ev(`(() => { const f = __D().querySelector('#frame'); const d = f.contentDocument; const e = d && d.querySelector(${JSON.stringify(sel)}); if (!e) return null; const b = e.getBoundingClientRect(); return { l: b.left, t: b.top, w: b.width, h: b.height }; })()`),
  };
  // The page's DOM checkpoint (live: the remote page, via the probe).
  const lab = async (since = 0) => {
    if (live) { try { return await (await fetch(`${probe}/lab?since=${Math.round(since + (clock?.off ?? 0))}`)).json(); } catch { return null; } }
    return JSON.parse(await ev(`JSON.stringify({ t: Date.now(), url: location.href, lab: window.__lab ? __lab() : null, log: (window.__labLog || []).filter((e) => e.t > ${since}) })`));
  };
  const step = async (name, opts, fn) => {
    const t0 = Date.now();
    const r0 = await api.rect(opts.region);
    const n0 = inputs.length;
    const tIn = await fn();
    const key = typeof tIn === "object" ? tIn : { at: tIn };
    const window = opts.window ?? 1500;
    await sleep(Math.max(0, (key.at ?? key.press) + window - Date.now()));
    const r1 = await api.rect(opts.region);
    const st = await lab(t0);
    const tr = live ? await ev("JSON.stringify(p.trace())").then(JSON.parse) : null;
    const rec = { name, kind: opts.kind, scope: opts.scope ?? "lab", t0, ...key, window, r0, r1, expect: opts.expect ?? null, lab: st, inputs: inputs.slice(n0), trace: tr && { inputs: tr.inputs.filter((x) => x.sent >= t0 - 5), frames: tr.frames.filter((x) => x.arrived >= t0 - 5) } };
    J("steps.jsonl", rec);
    console.log(`${name.padEnd(28)} ${JSON.stringify(st?.lab ? { path: st.lab.path, c: st.lab.counter, t: st.lab.toggle, m: st.lab.modal, tab: st.lab.tab, js: st.lab.jsMenu, pk: st.lab.picked, rows: st.lab.rows, act: st.lab.active } : null)}`);
    return rec;
  };
  await script(api, step);
  await call("Page.stopScreencast");
  await sleep(300);
  clearTimeout(fail);
} catch (e) {
  console.error("lab failed:", e);
  process.exitCode = 1;
} finally {
  try { ws?.close(); } catch {}
  kill();
}
process.exit();
