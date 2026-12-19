// A recorded <video> is presented as an <img> in every engine (Chromium, and Playwright's Firefox
// and WebKit when installed): no <video> in the replay document, so no engine's media controls;
// its recorded box styles apply (the fixture's only styling is a `video { object-fit: cover;
// border-radius: 24px; ... }` rule, which can't match an img); and the frame it shows follows the
// recorded media state on seek and on playback.
// tests/fixtures/video.dcast: a 4 s clip whose colour (hue = 37 * k mod 360) and label name
// k = the tenth of a second, recorded with `domcast rec` (live currentTime 2.0826 at t=2086).
import fs from "node:fs";
import http from "node:http";
import { createRequire } from "node:module";
import path from "node:path";

const here = path.dirname(new URL(import.meta.url).pathname);
const dist = process.env.DIST || path.join(here, "../../dist");
const file = path.join(here, "../fixtures/video.dcast");
const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
let pw;
try {
  pw = createRequire(path.join(here, "../../../playwright/package.json"))("playwright");
} catch {
  console.log("SKIP video: playwright not installed");
  process.exit(0);
}

// A seek ends with its own frame on the image, not the one before it (each seek below, read at once).
const page = `<!doctype html><style>body{margin:0}</style><div id=m style="width:1280px;height:800px"></div>
<script src="/player.min.js"></script><script>
// Which tenth of a second the replayed video shows, from the colour of its image.
// Candidates near the expected tenth only: adjacent tenths are 37 degrees of hue apart, so an
// engine's colour conversion (Firefox's is more saturated) can't pick another frame.
const tenth = (img, want) => { const c = document.createElement("canvas"); c.width = c.height = 1; const x = c.getContext("2d");
  x.drawImage(img, 20, 20, 1, 1, 0, 0, 1, 1); const [r, g, b] = x.getImageData(0, 0, 1, 1).data;
  const mx = Math.max(r, g, b), mn = Math.min(r, g, b), d = mx - mn; let h = 0;
  if (d) h = mx === r ? ((g - b) / d) % 6 : mx === g ? (b - r) / d + 2 : (r - g) / d + 4;
  h = (h * 60 + 360) % 360; let best = 0, e = 999;
  for (let k = want - 3; k <= want + 3; k++) { const q = Math.abs((k * 37) % 360 - h), f = Math.min(q, 360 - q); if (f < e) { e = f; best = k; } } return best; };
window.ready=(async()=>{const p=await window.domcast.createPlayer(document.getElementById("m"),{src:"/f.dcast"});
// The current replay document (a rebuild from a keyframe is a new document in a new iframe).
const d=()=>[...document.querySelectorAll("#m iframe")].pop().contentDocument;const r={};
await p.seek(2086);const img=d().querySelector("img[data-dc-video]");const cs=d().defaultView.getComputedStyle(img);
r.videos=d().querySelectorAll("video").length;r.fit=cs.objectFit;r.radius=cs.borderTopLeftRadius;r.width=cs.width;r.seek=tenth(img,20);
// Seeking back rebuilds the document: the image is a new element.
await p.seek(1000);await p.playUntil(2832);await p.seek(2832);r.play=tenth(d().querySelector("img[data-dc-video]"),28);
r.seeks=[];for(let i=0;i<8;i++){const t=[2250,2450][i%2]+i*100;await p.seek(t);const want=Math.floor(t/100);r.seeks.push(tenth(d().querySelector("img[data-dc-video]"),want)-want);}
return r})();</script>`;
const server = http.createServer((q, r) => {
  if (q.url === "/") return r.writeHead(200, { "content-type": "text/html" }).end(page);
  if (q.url === "/f.dcast") return r.end(fs.readFileSync(file));
  const f = path.join(dist, path.basename(q.url));
  if (q.url.endsWith(".js") && fs.existsSync(f)) return r.writeHead(200, { "content-type": "text/javascript" }).end(fs.readFileSync(f));
  r.writeHead(404).end();
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const env = { ...process.env, MOZ_DISABLE_CONTENT_SANDBOX: "1", MOZ_DISABLE_GMP_SANDBOX: "1", MOZ_DISABLE_RDD_SANDBOX: "1", MOZ_DISABLE_SOCKET_PROCESS_SANDBOX: "1" };
let ok = true;
for (const name of ["chromium", "firefox", "webkit"]) {
  let b;
  try {
    b = name === "chromium"
      ? await pw.chromium.launch({ executablePath: CHROME, args: process.env.CHROME_NO_SANDBOX ? ["--no-sandbox"] : [] })
      : await pw[name].launch({ env, ...(name === "firefox" && { firefoxUserPrefs: { "media.volume_scale": "0.0" } }) }); // muted (Chromium: --mute-audio by default)
  } catch (e) {
    console.log(`SKIP video ${name}: ${String(e.message).split("\n")[0]}`);
    continue;
  }
  try {
    const p = await b.newPage({ viewport: { width: 1280, height: 800 } });
    await p.goto(`http://127.0.0.1:${server.address().port}/`);
    const r = await p.evaluate("window.ready");
    if (process.env.PNG_DIR) await p.screenshot({ path: `${process.env.PNG_DIR}/video-${name}.png` });
    // Frames: the recorded currentTime at t=2086 is 2.08 s (tenth 20), at t=2832 2.83 s (28); one
    // tenth either way is a frame boundary.
    const near = (got, want) => Math.abs(got - want) <= 1;
    const pass = r.videos === 0 && r.fit === "cover" && r.radius === "24px" && r.width === "480px" && near(r.seek, 20) && near(r.play, 28) && r.seeks.every((x) => near(x, 0));
    if (!pass) ok = false;
    console.log(`${pass ? "PASS" : "FAIL"} video ${name} ${b.version()}: ${JSON.stringify(r)}`);
  } finally {
    await b.close();
  }
}
server.close();
if (!ok) process.exitCode = 1;
