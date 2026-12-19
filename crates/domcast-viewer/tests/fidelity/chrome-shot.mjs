// Chrome reference screenshot of a .dcast, laid out like the native viewer window
// (full-window <domcast-player controls copy-mode search>, seek to START ms), for
// side-by-side comparison with `domcast-viewer --snapshot` (WKWebView).
//
// node chrome-shot.mjs <file.dcast> <out.png> <width> <height> [startMs]
// env: CHROME=path, CHROME_NO_SANDBOX=1 inside sandboxes
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const [file, out, w, h, start = "0"] = process.argv.slice(2);
if (!file || !out || !w || !h) {
  console.error("usage: chrome-shot.mjs <file.dcast> <out.png> <width> <height> [startMs]");
  process.exit(2);
}
const here = path.dirname(new URL(import.meta.url).pathname);
const player = fs.readFileSync(path.join(here, "../../assets/player.min.js"), "utf8");
const b64 = fs.readFileSync(file).toString("base64");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "dc-shot-"));
const html = `<!doctype html><html><head><meta charset=utf-8><style>
html,body{margin:0;height:100%;background:#0b0d12;overflow:hidden}
domcast-player{position:absolute;inset:0;border-radius:0}</style></head><body>
<domcast-player id=p controls search fit=contain></domcast-player>
<script>${player.replace(/<\/script/g, "<\\/script")}</script><script>
const el=document.getElementById("p");
el.addEventListener("load",async()=>{el.setAttribute("copy-mode","");await el.player.seek(${Number(start)});
const f=el.shadowRoot.querySelector("iframe");try{await f.contentDocument.fonts.ready}catch{}
document.title="READY";});
el.addEventListener("error",e=>document.title="ERR "+(e.detail&&e.detail.message));
const b=Uint8Array.from(atob("${b64}"),c=>c.charCodeAt(0));
el.setAttribute("src",URL.createObjectURL(new Blob([b])));
</script></body></html>`;
fs.writeFileSync(path.join(tmp, "page.html"), html);
const chrome =
  process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const args = [
  "--headless=new",
  "--mute-audio",
  "--disable-gpu",
  "--no-first-run",
  "--hide-scrollbars",
  `--user-data-dir=${tmp}/prof`,
  `--window-size=${w},${h}`,
  "--force-device-scale-factor=2",
  "--virtual-time-budget=8000",
  `--screenshot=${path.resolve(out)}`,
  `file://${tmp}/page.html`,
];
if (process.env.CHROME_NO_SANDBOX) args.unshift("--no-sandbox");
execFileSync(chrome, args, { stdio: ["ignore", "ignore", "ignore"] });
fs.rmSync(tmp, { recursive: true, force: true });
console.log(`wrote ${out}`);
