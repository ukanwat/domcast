// The landing page's streaming demo (site/src/scripts/live.ts on the recorded session): the lag it
// shows is the time from a change to its place on screen. It is at least the simulated network's
// 40 ms at every moment of a playing, a busy page included, and never a leftover of the clock the
// page was set up on. LIVE_TS=path runs another version of the script.
import fs from "node:fs";
import http from "node:http";
import { createRequire } from "node:module";
import path from "node:path";
import { inEachBrowser, same } from "./browsers.mjs";

const here = path.dirname(new URL(import.meta.url).pathname);
const dist = process.env.DIST || path.join(here, "../../dist");
const pub = path.join(here, "../../../../site/public");
const { buildSync } = createRequire(import.meta.url)("esbuild");
const js = buildSync({ entryPoints: [process.env.LIVE_TS || path.join(here, "../../../../site/src/scripts/live.ts")], bundle: true, write: false, format: "iife", globalName: "live", target: "es2022" }).outputFiles[0].text;
const side = (s) => `<figure data-side="${s}"><div class="view"><div class="bw-stage"></div></div></figure>`;
const html = `<!doctype html><link rel=icon href="data:,"><style>.view{width:500px;height:312px;overflow:hidden;position:relative}.bw-stage>*{position:absolute;width:1024px;height:640px;border:0}</style>
<section><div id=duo data-base="/" data-app="/slackwater/app/index.html">${side("src")}${side("copy")}</div>
<b data-duo-ms>–</b><button data-duo-swap></button><button data-duo-zoom></button><button data-duo-again></button></section>
<script>${js}</script><script>
window.seen=[];const ms=document.querySelector("[data-duo-ms]");new MutationObserver(()=>seen.push(ms.textContent)).observe(ms,{childList:true,characterData:true,subtree:true});
// A busy page: the main thread is blocked 150 ms of every 400 for the first seconds.
const busy=setInterval(()=>{const e=performance.now()+150;while(performance.now()<e);},400);setTimeout(()=>clearInterval(busy),5000);
live.mountDuo(document.getElementById("duo"));</script>`;
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml" };
const server = http.createServer((q, r) => {
  const u = new URL(q.url, "http://x").pathname.replace(/^\/domcast/, "");
  if (u === "/") return r.writeHead(200, { "content-type": "text/html" }).end(html);
  const f = u.startsWith("/assets/") ? path.join(dist, path.basename(u)) : path.join(pub, u.endsWith("/") ? u + "index.html" : u);
  if (!f.startsWith(dist) && !f.startsWith(pub) || !fs.existsSync(f)) return r.writeHead(404).end();
  r.writeHead(200, { "content-type": types[path.extname(f)] || "application/octet-stream" }).end(fs.readFileSync(f));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));

await inEachBrowser("landing-lag", async (name, b) => {
  const p = await b.newPage({ viewport: { width: 1100, height: 900 } });
  await p.goto(`http://127.0.0.1:${server.address().port}/`);
  await p.waitForFunction(() => window.seen.length >= 8, null, { timeout: 40000 });
  const seen = await p.evaluate(() => window.seen.map(parseFloat));
  console.log(`  ${name}: ${seen.join(" ")} ms`);
  // (The upper bound is for the unit, not the speed: a loaded machine is slower.)
  return same(name, { wrong: seen.filter((n) => !(n >= 40 && n < 10000)) }, { wrong: [] });
});
server.close();
