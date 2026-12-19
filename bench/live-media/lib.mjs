// Headless viewer on this Mac: Chrome by CDP, driving the domcast live viewer page.
import { spawn } from "node:child_process";
import { writeFileSync, rmSync } from "node:fs";
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
export const log = (...a) => console.log(new Date().toISOString().slice(11, 23), ...a);
export async function viewer(url, { w = 1280, h = 860, args = [] } = {}) {
  const port = 9450 + Math.floor(Math.random() * 40);
  const prof = `/tmp/dc-media-${port}`;
  const chrome = spawn("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", ["--headless=new", "--disable-features=OptimizationGuideModelDownloading,OptimizationHintsFetching,OptimizationTargetPrediction,OptimizationHints", "--no-sandbox", `--remote-debugging-port=${port}`, `--user-data-dir=${prof}`, `--window-size=${w},${h}`, "--autoplay-policy=no-user-gesture-required", "--mute-audio", ...args, "about:blank"], { stdio: "ignore" });
  let list; for (let i = 0; i < 50; i++) { try { list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json(); if (list.length) break; } catch {} await sleep(200); }
  const ws = new WebSocket(list.find((t) => t.type === "page").webSocketDebuggerUrl); await new Promise((r) => ws.addEventListener("open", r));
  let id = 0; const pending = new Map(); const handlers = [];
  ws.addEventListener("message", (m) => { const d = JSON.parse(m.data); if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); } else if (d.method) for (const f of handlers) f(d); });
  const call = (method, params = {}) => new Promise((r) => { const i = ++id; pending.set(i, r); ws.send(JSON.stringify({ id: i, method, params })); });
  const ev = async (e) => { const r = await call("Runtime.evaluate", { expression: e, returnByValue: true, awaitPromise: true }); if (r.result?.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails).slice(0, 400)); return r.result?.result?.value; };
  const until = async (e, ms = 20000) => { const t0 = Date.now(); while (Date.now() - t0 < ms) { try { if (await ev(e)) return Date.now() - t0; } catch {} await sleep(25); } return null; };
  const shot = async (path, clip) => { const r = await call("Page.captureScreenshot", { format: "png", ...(clip ? { clip: { ...clip, scale: 1 } } : {}) }); writeFileSync(path, Buffer.from(r.result.data, "base64")); };
  const click = async (x, y) => {
    await call("Input.dispatchMouseEvent", { type: "mouseMoved", x, y, button: "none" });
    await call("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
    await sleep(70);
    await call("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", buttons: 0, clickCount: 1 });
  };
  const key = async (k, code, vk, text) => {
    await call("Input.dispatchKeyEvent", { type: "keyDown", key: k, code, windowsVirtualKeyCode: vk, ...(text ? { text } : {}) });
    await call("Input.dispatchKeyEvent", { type: "keyUp", key: k, code, windowsVirtualKeyCode: vk });
  };
  await call("Page.enable"); await call("Runtime.enable");
  // Never play sound on this Mac: besides --mute-audio, anything routed to the speakers goes to a
  // MediaStream destination instead (the audio clock still runs, so timings stay measurable).
  await call("Page.addScriptToEvaluateOnNewDocument", { source: `(() => { const c = AudioNode.prototype.connect; AudioNode.prototype.connect = function (d, ...r) { if (d instanceof AudioDestinationNode) { const ctx = d.context; d = ctx.__sink || (ctx.__sink = ctx.createMediaStreamDestination()); } return c.call(this, d, ...r); }; })()` });
  handlers.push((d) => { if (d.method === "Runtime.consoleAPICalled" && /error|warn/.test(d.params.type)) console.log("  [viewer console]", d.params.type, d.params.args.map((a) => a.value ?? a.description).join(" ").slice(0, 300)); if (d.method === "Runtime.exceptionThrown") console.log("  [viewer exception]", JSON.stringify(d.params.exceptionDetails).slice(0, 300)); });
  await call("Emulation.setDeviceMetricsOverride", { width: w, height: h, deviceScaleFactor: 1, mobile: false });
  await call("Page.navigate", { url });
  const helpers = `window.__RD = () => document.querySelector('#stage iframe')?.contentDocument; window.__pt = (e) => { const f = document.querySelector('#stage iframe'); const r = f.getBoundingClientRect(); const k = r.width / f.offsetWidth; const b = e.getBoundingClientRect(); return { x: r.left + (b.left + b.width / 2) * k, y: r.top + (b.top + b.height / 2) * k, w: b.width * k, h: b.height * k, l: r.left + b.left * k, t: r.top + b.top * k }; }; 1`;
  const close = () => { try { chrome.kill("SIGKILL"); } catch {} try { rmSync(prof, { recursive: true, force: true }); } catch {} };
  process.on("exit", close);
  return { call, ev, until, shot, click, key, helpers, close, handlers };
}
