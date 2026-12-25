// The size of <domcast-player>, in every engine: with no height set it takes the recording's shape
// plus its bars, whatever its `display`; with one set, it fills that.
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { inEachBrowser, same } from "./browsers.mjs";
import { dcast, makeDoc } from "./harness.mjs";

const here = path.dirname(new URL(import.meta.url).pathname);
const dist = process.env.DIST || path.join(here, "../../dist");
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, [[5, "button", { id: "t" }, [[6, "#t", "x"]]]]]]]]];
const vp = { w: 800, h: 400, dpr: 1 };
const file = dcast(makeDoc({ tree, vp }, [[200, "ptr", { epoch: 0, k: "d", x: 20, y: 20, id: 5 }], [260, "ptr", { epoch: 0, k: "c", x: 20, y: 20, id: 5 }]], 1000));
// [attributes, style, style of its parent, height of the replay's box (null: what the bar leaves of `total`), total]
const cases = {
  plain: ["", "", "", 300, 300],
  steps: ["steps", "", "", 300],
  "steps, block": ["steps", "display:block", "", 300],
  "controls, grid": ["controls", "display:grid", "", 300],
  "height, block": ["steps", "display:block;height:250px", "", null, 250],
  "height, flex": ["controls", "display:flex;height:250px", "", null, 250],
  "min-height": ["controls", "min-height:400px", "", null, 400],
  "max-height": ["controls", "max-height:200px", "", null, 200],
  "min-height, block": ["steps", "display:block;min-height:400px", "", null, 400],
  "max-height, block": ["steps", "display:block;max-height:200px", "", null, 200],
  "fills a column": ["controls", "flex:1;min-height:0", "display:flex;flex-direction:column;height:500px", null, 500],
  "fills a column, block": ["controls", "flex:1;min-height:0;display:block", "display:flex;flex-direction:column;height:500px", null, 500],
  "100% of a sized parent": ["controls", "height:100%", "height:350px", null, 350],
  "100% of an unsized parent": ["controls", "height:100%", "", 300],
};
const html = `<!doctype html><link rel=icon href="data:,"><style>body{margin:0;width:600px}</style><script src="player.min.js"></script>` +
  Object.values(cases).map(([a, s, ps]) => `<div style="${ps}"><domcast-player src="f.dcast" ${a} style="${s}"></domcast-player></div>`).join("\n");
const server = http.createServer((q, r) => {
  if (q.url === "/") return r.writeHead(200, { "content-type": "text/html" }).end(html);
  if (q.url === "/f.dcast") return r.end(file);
  const f = path.join(dist, path.basename(q.url));
  if (!fs.existsSync(f)) return r.writeHead(404).end();
  r.writeHead(200, { "content-type": "text/javascript" }).end(fs.readFileSync(f));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));

await inEachBrowser("element-size", async (name, b) => {
  const p = await b.newPage({ viewport: { width: 800, height: 600 } });
  await p.goto(`http://127.0.0.1:${server.address().port}/`);
  await p.waitForFunction(() => [...document.querySelectorAll("domcast-player")].every((e) => e.player && (!e.hasAttribute("steps") || e.shadowRoot.querySelector(".dcst-bar"))));
  await p.waitForTimeout(200);
  const all = await p.evaluate(() => [...document.querySelectorAll("domcast-player")].map((e) => {
    const h = (x) => x?.getBoundingClientRect().height ?? 0, sr = e.shadowRoot;
    const f = [...sr.querySelectorAll("iframe")].pop().getBoundingClientRect(), s = sr.querySelector("[data-dc-stage]").getBoundingClientRect();
    return {
      total: h(e), stage: s.height, bar: h(sr.querySelector(".dcst-bar") || sr.querySelector(".bar:not([hidden])")),
      // The replay fits its box: it touches two sides and passes none.
      fits: Math.abs(Math.min(s.width - f.width, s.height - f.height)) < 1 && Math.max(f.width - s.width, f.height - s.height) < 1,
    };
  }));
  let ok = true;
  Object.entries(cases).forEach(([what, [a, , , stage, total]], i) => {
    const g = all[i], bar = a ? 1 : 0;
    ok = same(`${name} ${what} ${JSON.stringify(g)}`, { fits: g.fits, bar: g.bar > 30 ? 1 : 0, stage: Math.round(g.stage), total: Math.round(g.total) },
      { fits: true, bar, stage: Math.round(stage ?? total - g.bar), total: Math.round(total ?? stage + g.bar) }) && ok;
  });
  if (process.env.SHOT) await p.screenshot({ path: `${process.env.SHOT}-${name}.png`, fullPage: true });
  return ok;
});
server.close();
