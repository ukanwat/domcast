// `<DomcastPlayer steps>` of @domcast/react in a real app bundle: the click-through module comes with
// the bundle (nothing to host), clicking the highlighted element goes to the next step, onStep and
// onFinish report as the element's events do, and the app's own button styles don't reach the bar.
// Taking `steps` away leaves the plain player.
import fs from "node:fs";
import http from "node:http";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { inEachBrowser, same } from "./browsers.mjs";
import { dcast, makeDoc } from "./harness.mjs";

const here = path.dirname(new URL(import.meta.url).pathname);
const react = path.join(here, "../../../react");
const out = fs.mkdtempSync(path.join(os.tmpdir(), "dc-react-"));
await createRequire(import.meta.url)("esbuild").build({
  stdin: {
    resolveDir: react, loader: "tsx",
    contents: `import { useState } from "react"; import { createRoot } from "react-dom/client"; import { DomcastPlayer } from "./src/index";
const ev = ((window as any).ev = []);
function App() { const [steps, set] = useState(true); (window as any).setSteps = set;
  return <div style={{ width: 640, height: 445 }}><DomcastPlayer src="/f.dcast" steps={steps} autoplay onStep={(d) => ev.push(["step", d.index, d.count, d.text])} onFinish={(d) => ev.push(["finish", d.count])} onReady={(p) => ((window as any).player = p)}><i id="mine">mine</i></DomcastPlayer></div>; }
createRoot(document.getElementById("app")!).render(<App />);`,
  },
  bundle: true, splitting: true, format: "esm", outdir: out, jsx: "automatic", define: { "process.env.NODE_ENV": '"production"' }, logLevel: "error",
});
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", { style: "margin:0" }, [
  [5, "button", { style: "position:absolute;left:100px;top:100px;width:200px;height:60px" }, [[6, "#t", "One"]]],
  [7, "button", { style: "position:absolute;left:400px;top:300px;width:200px;height:60px" }, [[8, "#t", "Two"]]],
]]]]]];
const click = (t, id, x, y) => [[t, "ptr", { epoch: 0, k: "d", x, y, id }], [t + 50, "ptr", { epoch: 0, k: "u", x, y, id }], [t + 55, "ptr", { epoch: 0, k: "c", x, y, id }]];
const file = dcast(makeDoc({ tree, vp: { w: 800, h: 500, dpr: 1 } }, [[100, "mark", { name: "a", label: "Press One" }], ...click(300, 5, 200, 130), ...click(1000, 7, 500, 330)], 1300));
const html = `<!doctype html><link rel=icon href="data:,"><style>body{margin:0}button{height:70px;background:red;border:9px solid;width:100%}</style><div id=app></div><script type=module src="/stdin.js"></script>`;
const server = http.createServer((q, r) => {
  if (q.url === "/") return r.writeHead(200, { "content-type": "text/html" }).end(html);
  if (q.url === "/f.dcast") return r.end(file);
  const f = path.join(out, path.basename(q.url));
  if (!fs.existsSync(f)) return r.writeHead(404).end();
  r.writeHead(200, { "content-type": "text/javascript" }).end(fs.readFileSync(f));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));

await inEachBrowser("react-steps", async (name, b) => {
  const p = await b.newPage({ viewport: { width: 800, height: 600 } });
  const errors = [];
  p.on("console", (m) => m.type() === "error" && errors.push(m.text()));
  p.on("pageerror", (e) => errors.push(String(e)));
  await p.goto(`http://127.0.0.1:${server.address().port}/`);
  const until = (n) => p.waitForFunction((n) => window.ev.length >= n, n, { timeout: 15000 });
  await until(1);
  const hot = p.locator(".dcst .hot.on");
  await hot.waitFor();
  const r = await hot.boundingBox(), bar = await p.locator(".dcst-bar").boundingBox();
  // The replay is 640x400 (0.8 of the recording) and the bar has the rest.
  const at = [r.x + 3, r.y + 3, r.width - 6, r.height - 6].map(Math.round);
  if (process.env.SHOT) await p.screenshot({ path: `${process.env.SHOT}-${name}.png` });
  const press = async () => { const r = await hot.boundingBox(); await p.mouse.click(r.x + r.width / 2, r.y + r.height / 2); };
  await press();
  await until(2);
  await hot.waitFor();
  await press();
  await until(3);
  const ev = await p.evaluate(() => window.ev);
  await p.evaluate(() => window.setSteps(false));
  await p.waitForFunction(() => !document.querySelector(".dcst-bar"));
  await p.waitForFunction(() => document.querySelector("#app iframe").getBoundingClientRect().height === 400);
  const left = await p.evaluate(() => [document.querySelectorAll(".dcst").length, !!document.getElementById("mine")]);
  return same(name, { at, bar: [bar.y, bar.height].map(Math.round), ev, left, errors },
    { at: [80, 80, 160, 48], bar: [400, 45], ev: [["step", 0, 2, "Press One"], ["step", 1, 2, null], ["finish", 2]], left: [0, true], errors: [] });
});
server.close();
fs.rmSync(out, { recursive: true });
