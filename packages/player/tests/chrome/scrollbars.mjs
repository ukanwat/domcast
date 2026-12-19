import { gzipSync } from "node:zlib"; import fs from "node:fs";
// Real-Chrome check (jsdom has no layout): a recording from a browser that drew no scrollbars
// (`scrollbars: "hidden"`, headless Chrome) replays with the same geometry in a browser that
// draws them, even inside scrollers whose scrollbars the page styles (::-webkit-scrollbar,
// scrollbar-color) and inside shadow trees: a button in a scrolling dialog sits where it sat
// in the source, within 1 px. (A scrollbar narrows its scroller's content; text rewraps and
// everything below moves, so clicks would land elsewhere.)
// Run: pnpm build && node tests/chrome/scrollbars.mjs  (CHROME=path, CHROME_NO_SANDBOX=1 inside sandboxes)
import { execFileSync } from "node:child_process"; import os from "node:os"; import path from "node:path";
const here = path.dirname(new URL(import.meta.url).pathname);
const P = path.join(here, "../../dist/player.min.js");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "dc-bars-"));
const W = 800, H = 600;
const css = "body{margin:0;font:16px/1.4 sans-serif}#dlg{position:fixed;left:100px;top:40px;width:420px;height:400px;border:1px solid #888}" +
  "#content{height:300px;overflow:auto}#content::-webkit-scrollbar{width:16px;background:#ccc}#content::-webkit-scrollbar-thumb{background:#666}" +
  "#std{height:120px;overflow:auto;scrollbar-color:#666 #ddd}button{font:16px sans-serif;margin:4px}";
const text = "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. ".repeat(9);
// The page, as markup (the source) and as a recorded tree (the replay).
const markup = `<!doctype html><html><head><style>${css}</style></head><body><div id="dlg"><div id="content"><p>${text}</p><button id="b1">Reject all</button></div><button id="b2">Accept all</button></div>` +
  `<div id="std" style="position:fixed;left:560px;top:40px;width:200px"><p>${text}</p><button id="b3">More</button></div><div id="host" style="position:fixed;left:560px;top:300px;width:200px"></div>` +
  `<script>const s=document.getElementById('host').attachShadow({mode:'open'});s.innerHTML='<style>#in{height:120px;overflow:auto}#in::-webkit-scrollbar{width:14px;background:#ccc}</style><div id=in><p>${text}</p><button id=b4>Shadow</button></div>';</script></body></html>`;
let n = 100;
const t = (s) => [n++, "#t", s];
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[4, "style", {}, [t(css)]]]], [5, "body", {}, [
  [6, "div", { id: "dlg" }, [[7, "div", { id: "content" }, [[8, "p", {}, [t(text)]], [9, "button", { id: "b1" }, [t("Reject all")]]]], [10, "button", { id: "b2" }, [t("Accept all")]]]],
  [11, "div", { id: "std", style: `position:fixed;left:560px;top:40px;width:200px` }, [[12, "p", {}, [t(text)]], [13, "button", { id: "b3" }, [t("More")]]]],
  [14, "div", { id: "host", style: "position:fixed;left:560px;top:300px;width:200px" }, [[15, "#s", "open", [], [[16, "style", {}, [t("#in{height:120px;overflow:auto}#in::-webkit-scrollbar{width:14px;background:#ccc}")]], [17, "div", { id: "in" }, [[18, "p", {}, [t(text)]], [19, "button", { id: "b4" }, [t("Shadow")]]]]]]]],
]]]]]];
const frame = { url: "https://e.test/", title: "T", vp: { w: W, h: H, dpr: 1 }, colorScheme: "light", scroll: [0, 0], sheets: [], tree, scrollbar: 0, scrollbars: "hidden" };
const doc = { v: 1, meta: { createdAt: "2026-12-22T00:00:00Z", generator: "t", title: "t", url: "https://e.test/", viewport: { w: W, h: H, dpr: 1 }, colorScheme: "light", durationMs: 100, pages: [{ t: 0, url: "https://e.test/", title: "T", epoch: 0 }] }, assets: {}, events: [[0, "kf", { epoch: 0, frame }]] };
const gz = gzipSync(Buffer.from(JSON.stringify(doc))); const bin = Buffer.alloc(16 + gz.length);
bin.write("DCAST\x01\x00\x00", "latin1"); bin.writeUInt32LE(gz.length, 8); bin.writeUInt32LE(4, 12); gz.copy(bin, 16);
const measure = `(d)=>{const q=(id)=>d.getElementById(id)||d.getElementById('host').shadowRoot.getElementById(id);return Object.fromEntries(['b1','b2','b3','b4'].map(id=>{const r=q(id).getBoundingClientRect();return [id,[r.left,r.top,r.width,r.height].map(Math.round)];}));}`;
fs.writeFileSync(path.join(tmp, "source.html"), markup.replace("</body>", `<script>document.title="RESULT "+JSON.stringify((${measure})(document));</script></body>`));
fs.writeFileSync(path.join(tmp, "replay.html"), `<!doctype html><style>body{margin:0}</style><div id=a style="width:${W}px;height:${H}px"></div>
<script>${fs.readFileSync(P, "utf8").replace(/<\/script/g, "<\\/script")}</script><script>
(async()=>{const bytes=Uint8Array.from(atob("${bin.toString("base64")}"),c=>c.charCodeAt(0));
const p=await window.domcast.createPlayer(document.getElementById("a"),{src:bytes,fit:"none"});await p.seek(0);
const d=document.querySelector("#a iframe").contentDocument;document.title="RESULT "+JSON.stringify((${measure})(d));})().catch(e=>document.title="ERR "+e);
</script>`);
const chrome = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const run = (file, extra) => {
  const args = ["--headless=new", "--disable-gpu", "--no-first-run", `--user-data-dir=${tmp}/prof-${extra.length}`, `--window-size=${W},${H}`, "--virtual-time-budget=5000", ...extra, "--dump-dom", `file://${tmp}/${file}`];
  if (process.env.CHROME_NO_SANDBOX) args.unshift("--no-sandbox");
  const out = execFileSync(chrome, args, { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] });
  const m = out.match(/<title>RESULT ([^<]*)/); if (!m) { console.error(file, "no result:", out.match(/<title>[^<]*/)?.[0]); process.exit(1); }
  return JSON.parse(m[1].replace(/&quot;/g, '"'));
};
const source = run("source.html", ["--hide-scrollbars"]); // the recording browser: no scrollbars
const replay = run("replay.html", []); // the viewer: draws scrollbars
let ok = true;
for (const id of Object.keys(source)) {
  const same = source[id].every((v, i) => Math.abs(v - replay[id][i]) <= 1);
  ok &&= same;
  console.log(`${same ? "ok  " : "FAIL"} ${id}: source ${source[id]} replay ${replay[id]}`);
}
process.exit(ok ? 0 : 1);
