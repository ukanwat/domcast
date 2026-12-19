// Viewer frame rate and CPU while the live replica shows the lab's home page (it ticks every
// 50 ms, as real pages mutate): rAF intervals with and without a screencast, long tasks, and
// the top self-time functions of a CPU profile.
// usage: node prof.mjs <viewerUrl> [remoteSiteUrl=http://localhost:8080/]
import { spawn } from "node:child_process";
import { rmSync } from "node:fs";
const [viewer, site = "http://localhost:8080/"] = process.argv.slice(2);
const port = 9650 + Math.floor(Math.random() * 40);
const prof = `/tmp/dc-labprof-${port}`;
const chrome = spawn("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", ["--headless=new", "--disable-features=OptimizationGuideModelDownloading,OptimizationHintsFetching,OptimizationTargetPrediction,OptimizationHints", "--no-sandbox", "--mute-audio", "--hide-scrollbars", `--remote-debugging-port=${port}`, `--user-data-dir=${prof}`, "--window-size=1280,860", "about:blank"], { stdio: "ignore" });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
try {
  let list; for (let i = 0; i < 50; i++) { try { list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json(); if (list.length) break; } catch {} await sleep(200); }
  const ws = new WebSocket(list.find((t) => t.type === "page").webSocketDebuggerUrl); await new Promise((r) => ws.addEventListener("open", r));
  let id = 0; const pending = new Map();
  ws.addEventListener("message", (m) => { const d = JSON.parse(m.data); if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); } if (d.method === "Page.screencastFrame") ws.send(JSON.stringify({ id: ++id, method: "Page.screencastFrameAck", params: { sessionId: d.params.sessionId } })); });
  const call = (method, params = {}) => new Promise((r) => { const i = ++id; pending.set(i, r); ws.send(JSON.stringify({ id: i, method, params })); });
  const ev = async (expr) => (await call("Runtime.evaluate", { expression: expr, returnByValue: true, awaitPromise: true })).result?.result?.value;
  const until = async (expr, ms) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await ev(expr)) return true; } catch {} await sleep(50); } return false; };
  await call("Page.enable");
  await call("Emulation.setDeviceMetricsOverride", { width: 1280, height: 860, deviceScaleFactor: 1, mobile: false });
  await call("Page.addScriptToEvaluateOnNewDocument", { source: `window.__lt = []; new PerformanceObserver((l) => { for (const e of l.getEntries()) window.__lt.push([Math.round(e.startTime), Math.round(e.duration)]); }).observe({ type: 'longtask', buffered: true });` });
  await call("Page.navigate", { url: viewer });
  console.log("control", await until("window.p && p.hasControl()", 30000));
  await ev(`p.navigate(${JSON.stringify(site)})`);
  await until("(() => { const f = document.querySelector('#stage iframe'); return f && f.contentDocument && f.contentDocument.querySelector('#tick'); })()", 20000);
  await sleep(2000);
  const raf = (ms) => ev(`new Promise((ok) => { const ts = []; const end = performance.now() + ${ms}; const f = (t) => { ts.push(t); if (t < end) requestAnimationFrame(f); else { const d = ts.slice(1).map((x, i) => x - ts[i]).sort((a, b) => a - b); ok({ n: d.length, p50: Math.round(d[d.length >> 1]), p90: Math.round(d[Math.floor(d.length * 0.9)]), max: Math.round(d[d.length - 1]), events: p.liveStats().eventsPerSec }); } }; requestAnimationFrame(f); })`);
  console.log("rAF without screencast", JSON.stringify(await raf(4000)));
  await call("Page.startScreencast", { format: "jpeg", quality: 85, everyNthFrame: 1 });
  console.log("rAF with screencast   ", JSON.stringify(await raf(4000)));
  await call("Page.stopScreencast");
  await call("Profiler.enable");
  await call("Profiler.setSamplingInterval", { interval: 200 });
  await call("Profiler.start");
  await sleep(5000);
  const { result } = await call("Profiler.stop");
  const nodes = result.profile.nodes;
  const self = new Map();
  const dt = result.profile.timeDeltas;
  const byId = new Map(nodes.map((n) => [n.id, n]));
  result.profile.samples.forEach((s, i) => { const n = byId.get(s); const c = n.callFrame; const k = `${c.functionName || "(anon)"} ${c.url.split("/").pop()}:${c.lineNumber}:${c.columnNumber}`; self.set(k, (self.get(k) || 0) + (dt[i] || 0) / 1000); });
  const total = [...self.values()].reduce((a, b) => a + b, 0);
  console.log(`profile ${Math.round(total)} ms over 5 s; top self time:`);
  for (const [k, v] of [...self].sort((a, b) => b[1] - a[1]).slice(0, 18)) console.log(`  ${v.toFixed(0).padStart(6)} ms  ${k}`);
  console.log("long tasks (last 5 s):", JSON.stringify(await ev("__lt.filter((x) => x[0] > performance.now() - 6000).length")));
  ws.close();
} finally { chrome.kill(); await sleep(300); rmSync(prof, { recursive: true, force: true }); }
process.exit();
