// Recording check of platform fonts (SCHEMA.md §3.3): a page is recorded with `domcast rec`,
// optimized with `domcast opt`, and replayed in a browser that does not have the page's fonts;
// every pixel is compared with real Chrome showing the page with them.
//   iframe: text in a frame, a frame in it and a cross-site frame, each with fonts of its own
//   blink:  `BlinkMacSystemFont` font lists, `system-ui`, bold and italic
// Controls: the page itself in the browser without the fonts must differ (they are really hidden),
// and so must a recording without platform fonts (the packed fonts are what makes it equal).
// run.sh runs it in the lab container, where fontconfig hides the fonts. On macOS nothing can be
// hidden: the replay is compared with the page on the same machine, without the controls.
//   node check.mjs <domcast> <chrome> <player.min.js> <outDir> [fontconfig file of the replay browser]
import fs from "node:fs"; import http from "node:http"; import os from "node:os"; import path from "node:path";
import { execFile, spawn } from "node:child_process";
import { promisify } from "node:util";
const [BIN, CHROME, PLAYER, OUT, HIDDEN] = process.argv.slice(2);
fs.mkdirSync(OUT, { recursive: true });
const W = 800, H = 600, MAX_DIFF = 0; // px
const mac = process.platform === "darwin";
const F = mac ? ["Avenir Next", "Menlo", "Futura", "Verdana"] : ["Inter", "Noto Mono", "Liberation Mono", "Liberation Sans"];
// Few letters of each script: a subset must not be drawn differently for lacking the others.
const T = "Office affix AVATAR Quick wiz 0123 (a-b) Жук ψάξε";
const lines = (fam) => ["", "font-weight:700", "font-style:italic", "font-size:26px"].map((s) => `<p style='font-family:${fam};${s}'>${T}</p>`).join("");
const doc = (body) => `<!doctype html><meta charset=utf-8><style>body{margin:8px;background:#fff}p{margin:2px 0;font-size:17px;white-space:nowrap}iframe{border:0;display:block}</style>${body}`;
const pages = {
  "/iframe": (port) => doc(`${lines(`"${F[3]}"`)}<iframe src=/child width=780 height=290></iframe><iframe src=http://localhost:${port}/cross width=780 height=140></iframe>`),
  "/child": () => doc(`${lines(`"${F[0]}"`)}<iframe src=/grand width=700 height=140></iframe>`),
  "/grand": () => doc(lines(`"${F[1]}"`)),
  "/cross": () => doc(lines(`"${F[2]}"`)),
  "/blink": () => doc(lines(`BlinkMacSystemFont,"Segoe UI","${F[0]}",sans-serif`) + lines("-apple-system,BlinkMacSystemFont,sans-serif") + lines("system-ui") + lines(`BlinkMacSystemFont,"${F[1]}"`)),
};
const files = {};
const server = http.createServer((q, r) => {
  const u = new URL(q.url, "http://x").pathname;
  if (pages[u]) return r.writeHead(200, { "content-type": "text/html; charset=utf-8" }).end(pages[u](server.address().port));
  if (files[u]) return r.writeHead(200, { "content-type": u.endsWith(".js") ? "text/javascript" : u.endsWith(".dcast") ? "application/octet-stream" : "text/html" }).end(files[u]);
  r.writeHead(404).end();
});
await new Promise((ok) => server.listen(0, "0.0.0.0", ok));
const base = `http://127.0.0.1:${server.address().port}`;
files["/player.min.js"] = fs.readFileSync(PLAYER);
files["/media.min.js"] = fs.readFileSync(path.join(path.dirname(PLAYER), "media.min.js"));
files["/replay"] = `<!doctype html><body style="margin:0;background:#fff"><div id=s style="width:${W}px;height:${H}px"></div><script src=player.min.js></script>`;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
/** A headless Chrome (with a fontconfig file, or the machine's fonts), driven over CDP. */
async function browser(name, fontconfig) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), `font-replay-${name}-`));
  const proc = spawn(CHROME, ["--headless=new", "--no-sandbox", "--mute-audio", "--incognito", "--hide-scrollbars", "--remote-debugging-port=0", `--user-data-dir=${dir}`,
    "--disable-features=OptimizationGuideModelDownloading,OptimizationHintsFetching,OptimizationTargetPrediction,OptimizationHints", "about:blank"],
  { stdio: "ignore", env: { ...process.env, ...(fontconfig && { FONTCONFIG_FILE: fontconfig }) } });
  const portFile = path.join(dir, "DevToolsActivePort");
  for (let i = 0; i < 150 && !(fs.existsSync(portFile) && fs.readFileSync(portFile, "utf8").includes("\n")); i++) await sleep(100);
  const port = fs.readFileSync(portFile, "utf8").split("\n")[0];
  const target = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find((t) => t.type === "page");
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((ok, no) => { ws.onopen = ok; ws.onerror = no; });
  let n = 0; const wait = new Map();
  ws.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id) { const [ok, no] = wait.get(d.id); wait.delete(d.id); d.error ? no(new Error(JSON.stringify(d.error))) : ok(d.result); } };
  const send = (method, params = {}) => new Promise((ok, no) => { wait.set(++n, [ok, no]); ws.send(JSON.stringify({ id: n, method, params })); });
  const run = async (expression) => {
    const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
    return r.result.value;
  };
  await send("Emulation.setDeviceMetricsOverride", { width: W, height: H, deviceScaleFactor: 1, mobile: false });
  return {
    run,
    async open(url) { await send("Page.navigate", { url }); for (let i = 0; i < 100; i++) { await sleep(100); if (await run(`document.readyState==="complete"&&location.href===${JSON.stringify(url)}`).catch(() => false)) break; } await sleep(500); },
    async shot(file) { const { data } = await send("Page.captureScreenshot", { format: "png" }); fs.writeFileSync(path.join(OUT, file), Buffer.from(data, "base64")); return data; },
    async close() { proc.kill(); await new Promise((r) => (proc.exitCode === null && proc.signalCode === null ? proc.once("exit", r) : r())); try { fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }); } catch {} /* its last children may still be writing */ },
  };
}
const real = await browser("real");
const viewer = await browser("viewer", HIDDEN);
/** Pixels that differ at all, and the largest channel difference. */
const diff = (a, b) => real.run(`(async () => {
  const im = async (s) => { const m = await createImageBitmap(await (await fetch("data:image/png;base64," + s)).blob()); const g = new OffscreenCanvas(m.width, m.height).getContext("2d"); g.drawImage(m, 0, 0); return g.getImageData(0, 0, m.width, m.height); };
  const [x, y] = [await im("${a}"), await im("${b}")];
  if (x.width !== y.width || x.height !== y.height) return { px: -1, max: 255 };
  let px = 0, max = 0;
  for (let i = 0; i < x.data.length; i += 4) { const d = Math.max(...[0, 1, 2].map((c) => Math.abs(x.data[i + c] - y.data[i + c]))); if (d) px++; if (d > max) max = d; }
  return { px, max };
})()`);
// (Async: this process serves the page being recorded.)
const cli = (...args) => promisify(execFile)(BIN, args, { env: { ...process.env, CHROME_NO_SANDBOX: "1", CHROME_PATH: CHROME } });
let ok = true;
const check = (what, good, more) => { ok &&= good; console.log(`${good ? "ok  " : "FAIL"} ${what}${more}`); };
try {
  for (const name of ["iframe", "blink"]) {
    const f = (s) => path.join(OUT, `${name}${s}.dcast`);
    const rec = (out, ...more) => cli("rec", `${base}/${name}`, "-o", out, "--viewport", `${W}x${H}`, "--duration", "2s", "--force", ...more);
    await rec(f("")); await cli("opt", f(""), "-o", f("-opt"), "--force"); await rec(f("-nofonts"), "--no-platform-fonts");
    await real.open(`${base}/${name}`);
    const want = await real.shot(`${name}-real.png`);
    const again = await diff(want, await real.shot(`${name}-real2.png`));
    check(`${name}: real Chrome draws the page the same twice`, again.px === 0, ` (${again.px} px)`);
    for (const [s, what] of [["", "recording"], ["-opt", "optimized recording"], ["-nofonts", "control: recording without platform fonts"]]) {
      files[`/${name}${s}.dcast`] = fs.readFileSync(f(s));
      await viewer.open(`${base}/replay`);
      await viewer.run(`(async () => { const p = await domcast.createPlayer(document.getElementById("s"), { src: "/${name}${s}.dcast", fit: "none" }); await p.seek(p.meta().durationMs); })()`);
      await sleep(500);
      const d = await diff(want, await viewer.shot(`${name}${s}-replay.png`));
      const more = ` (${d.px} px differ of ${W * H}, max ${d.max}; ${fs.statSync(f(s)).size} B)`;
      if (s !== "-nofonts") check(`${name}: ${what} draws as real Chrome`, d.px >= 0 && d.px <= MAX_DIFF, more);
      else if (HIDDEN) check(`${name}: ${what} differs`, d.px > 500, more);
    }
    if (HIDDEN) {
      await viewer.open(`${base}/${name}`);
      const d = await diff(want, await viewer.shot(`${name}-hidden.png`));
      check(`${name}: control: the page without its fonts differs`, d.px > 500, ` (${d.px} px)`);
    }
  }
} finally {
  await real.close(); await viewer.close(); server.close();
}
process.exit(ok ? 0 : 1);
