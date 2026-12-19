// The streaming demo's data: one real `domcast rec --stream` session, kept as it crossed the wire.
//
//   node stream.mjs <app url> <out.bin> [player-live.min.js]      (DOMCAST = the CLI binary)
//
// The app must be served from site/public/slackwater (the build the site embeds): the file keeps
// its fingerprint, and the site refuses to build with another one.
//
// It starts the stream, joins it with the real live player in a second browser, and drives the
// recorded page with real input. It keeps two things: every WebSocket frame the player received,
// with its arrival time, and the page's own log of the input it got. The site plays the log into
// the real app and the frames into the same live player, on one clock (src/scripts/live.ts).
// Both browsers are on this machine, so the capture has no network in it.
//
// File: [u32 LE header length][header JSON][frames...]; header.frames = [[arrival ms, bytes], ...].
import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { fingerprint } from "../scripts/fingerprint.mjs";
const here = import.meta.dirname, self = import.meta.filename;
const { chromium } = createRequire(path.join(here, "../../packages/playwright/x.js"))("playwright");
const pointer = createRequire(self)("./pointer.cjs"), { wait } = pointer;
const brisk = (o = {}) => ({ ms: 330, settle: 60, ...o });
const moveTo = (p, x, y, o) => pointer.moveTo(p, x, y, brisk(o)), click = (p, l, o) => pointer.click(p, l, brisk(o));
const PORT = 8791, TOKEN = "demo", VP = { width: 1024, height: 640 };

if (!process.env.DOMCAST_CDP_URL) {
  const [url, out, player = path.join(here, "../../packages/player/dist/player-live.min.js")] = process.argv.slice(2);
  const p = spawn(process.env.DOMCAST, ["rec", url, "--stream", `127.0.0.1:${PORT}`, "--token", TOKEN, "--experimental", "--viewport", `${VP.width}x${VP.height}`, "--no-platform-fonts", "--json", "--", "node", self], { stdio: ["ignore", "ignore", "inherit"], env: { ...process.env, STREAM_OUT: path.resolve(out), STREAM_PLAYER: path.resolve(player) } });
  p.on("exit", (c) => process.exit(c ?? 1));
} else {
  await drive().then(() => process.exit(0), (e) => { console.error(e); process.exit(1); });
}

async function drive() {
  // the viewer: the live player, on a page that notes each frame before the player sees it
  const srv = http.createServer((q, r) => {
    if (q.url.startsWith("/media.min.js")) { r.setHeader("content-type", "text/javascript"); return r.end(fs.readFileSync(path.join(path.dirname(process.env.STREAM_PLAYER), "media.min.js"))); }
    if (q.url === "/p.js") { r.setHeader("content-type", "text/javascript"); return r.end(fs.readFileSync(process.env.STREAM_PLAYER)); }
    r.setHeader("content-type", "text/html");
    r.end(`<body style="margin:0"><div id="d" style="width:${VP.width}px;height:${VP.height}px"></div><script>
      window.got = [];
      const Native = WebSocket;
      window.WebSocket = class extends Native { constructor(...a) { super(...a); this.addEventListener("message", (m) => got.push([performance.timeOrigin + performance.now(), m.data])); } };
    </script><script src="/p.js"></script>`);
  }).listen(0, "127.0.0.1");
  await new Promise((r) => srv.once("listening", r));
  const viewer = await chromium.launch({ channel: "chrome", args: ["--mute-audio", ...(process.env.CHROME_NO_SANDBOX ? ["--no-sandbox"] : []), "--disable-features=OptimizationGuideModelDownloading,OptimizationHintsFetching,OptimizationTargetPrediction,OptimizationHints"] });
  const vp = await viewer.newPage({ viewport: VP });
  vp.on("pageerror", (e) => console.error("viewer:", e.message));
  await vp.goto(`http://127.0.0.1:${srv.address().port}/`);

  const browser = await chromium.connectOverCDP(new URL(process.env.DOMCAST_CDP_URL).origin.replace(/^ws/, "http"));
  const page = browser.contexts().flatMap((c) => c.pages()).find((p) => !p.url().startsWith("about:"));
  await page.waitForFunction(() => window.slackwater && document.querySelector(".ship"));
  await wait(800);
  await vp.evaluate(async ([port, token]) => { window.live = await domcast.createLivePlayer(document.getElementById("d"), { src: `ws://127.0.0.1:${port}/?t=${token}`, cache: false, captureInput: false }); }, [PORT, TOKEN]);
  await wait(1500);

  await session(page);
  await wait(1200);

  const log = await page.evaluate(() => window.slackwater.log);
  const got = await vp.evaluate(async () => Promise.all(window.got.map(async ([t, d]) => [t, btoa(Array.from(new Uint8Array(d), (c) => String.fromCharCode(c)).join(""))])));
  const stats = await vp.evaluate(() => window.live.liveStats());
  await viewer.close(); srv.close();
  const frames = got.map(([t, b]) => [t, Buffer.from(b, "base64")]);
  // clock probes answer this viewer's own; the site's player gets its own answers
  const keep = frames.filter(([, b]) => ![0x01, 0x05, 0x06].includes(b[0]));
  const hello = frames.find(([, b]) => b[0] === 0x01)[1];
  const { gunzipSync } = await import("node:zlib");
  const body = hello.subarray(5), text = body[0] === 0x1f && body[1] === 0x8b ? gunzipSync(body) : body;
  const header = Buffer.from(JSON.stringify({ app: fingerprint(path.join(here, "../public/slackwater")), hello: JSON.parse(text.toString()), t0: stats.t0Ms, viewport: VP, log: log.map((e) => [Math.round(e[0]), ...e.slice(1)]), frames: keep.map(([t, b]) => [Math.round(t), b.length]) }));
  const len = Buffer.alloc(4); len.writeUInt32LE(header.length);
  fs.writeFileSync(process.env.STREAM_OUT, Buffer.concat([len, header, ...keep.map((f) => f[1])]));
  console.error(`${keep.length} frames, ${log.length} inputs, ${((log.at(-1)[0] - log[0][0]) / 1000).toFixed(1)} s, capture latency p50 ${stats.latencyMs.p50.toFixed(0)} ms p95 ${stats.latencyMs.p95.toFixed(0)} ms`);
}

// About twenty seconds: hover, drag, settle, search by typing, a menu, a message, tides, dark mode.
async function session(page) {
  const at = (s) => page.locator(s).first(), type = async (t, ms = 75) => { for (const c of t) { await page.keyboard.type(c); await wait(ms); } };
  await moveTo(page, 620, 330, { ms: 300 });
  const s = await at("[data-ship=Aldis]").boundingBox(), x = s.x + 40, y = s.y + s.height / 2;
  await moveTo(page, x, y);
  await page.mouse.down();
  await moveTo(page, x + 34, y, { ms: 650, bend: 0 });
  await page.mouse.up();
  await wait(700);
  await click(page, at("[data-settle]"));
  await wait(1500);
  await click(page, at(".ap-tools .has-menu button"));
  await wait(250);
  for (const k of ["box", "ferry", "timber"]) { const b = await at(`[data-kind=${k}]`).boundingBox(); await moveTo(page, b.x + 60, b.y + b.height / 2, { ms: 220, settle: 120 }); }
  await click(page, at("[data-kind=ferry]"));
  await wait(900);
  await click(page, at("[data-find]"));
  await type("great skua");
  await wait(300);
  await page.keyboard.press("Enter");
  await wait(900);
  await click(page, at("[data-go=inbox]"));
  await wait(500);
  await click(page, at("article input"));
  await type("Yes, on the 15:00 tide", 48);
  await click(page, at("article [type=submit]"));
  await wait(800);
  await click(page, at("[data-go=tides]"));
  await wait(1300);
  await click(page, at("[data-settings]"));
  await wait(350);
  await click(page, at("[data-theme-seg] [data-v=dark]"));
  await wait(900);
  await click(page, at(".prefs [data-close]"));
  await click(page, at("[data-go=board]"));
  await wait(1400);
}
