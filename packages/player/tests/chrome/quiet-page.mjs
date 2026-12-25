// A page with a player on it asks for the recording once and logs nothing, in every engine: with
// the script before the element (WebKit's parser gives an element its attributes when it is already
// connected) and after it (`defer`: every engine does), and whatever the recorded page asked for
// that has no bytes in the file: a font's sources the browser never downloaded, `<link>`s that
// only load things. The file is as recorders before this wrote it (`url("")`).
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { inEachBrowser, same } from "./browsers.mjs";
import { dcast, makeDoc } from "./harness.mjs";

const here = path.dirname(new URL(import.meta.url).pathname);
const dist = process.env.DIST || path.join(here, "../../dist");
const woff2 = fs.readFileSync(path.join(here, "../../../../site/public/slackwater/assets/fonts/geist-latin-wght-normal.woff2"));
const h = "ab".repeat(16);
const css = `@font-face{font-family:A;src:url("dcast://a/${h}") format("woff2"),url("") format("truetype")}
@font-face{font-family:B;src:url("") format("woff2"),url('') format("woff") tech(variations),url("dcast://a/${h}") format("woff2")}
@font-face{font-family:C;src:url("")}
#a{font:40px A,monospace}#b{font:40px B,monospace}#c{font:40px C,monospace}
#bg{width:20px;height:20px;background:red url("") no-repeat;border-image:url("") 1;mask-image:url("")}`;
const rels = ["preload", "modulepreload", "prefetch", "preconnect", "dns-prefetch", "stylesheet", "alternate stylesheet", "icon", "manifest"];
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [
  [3, "head", {}, rels.map((rel, i) => [100 + i, "link", { rel, as: "font", crossorigin: "" }, []])],
  [4, "body", {}, [...["a", "b", "c"].map((id, i) => [10 + 2 * i, "span", { id }, [[11 + 2 * i, "#t", "iiiiiiiiii"]]]), [20, "div", { id: "bg" }, []]]],
]]]];
// A link that becomes a preload while the page runs.
const file = dcast(makeDoc({ tree, sheets: [{ id: 1, css }] }, [[500, "mut", { epoch: 0, attr: [[107, "rel", "preload"]] }]], 1000), { [h]: { bytes: woff2, mime: "font/woff2" } });

const el = `<domcast-player src="f.dcast" controls></domcast-player>`;
const pages = {
  "/before/": `<script src="player.min.js"></script>${el}`,
  "/after/": `${el}<script src="player.min.js" defer></script>`,
};
const got = [];
const server = http.createServer((q, r) => {
  got.push(q.url);
  if (q.url.endsWith("/f.dcast")) return r.end(file);
  const dir = "/" + q.url.split("/").slice(2, 3) + "/";
  if (q.url.endsWith("/")) return r.writeHead(200, { "content-type": "text/html" }).end(`<!doctype html><title>t</title><link rel=icon href="data:,">${pages[dir]}`);
  const f = path.join(dist, path.basename(q.url));
  if (!fs.existsSync(f)) return r.writeHead(404).end();
  r.writeHead(200, { "content-type": "text/javascript" }).end(fs.readFileSync(f));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));

await inEachBrowser("quiet-page", async (name, b) => {
  let ok = true;
  for (const dir of Object.keys(pages)) {
    const p = await b.newPage();
    const logs = [];
    p.on("console", (m) => logs.push(`${m.type()}: ${m.text()}`));
    p.on("pageerror", (e) => logs.push(String(e)));
    await p.goto(`http://127.0.0.1:${server.address().port}/${name}${dir}`);
    await p.waitForFunction(() => document.querySelector("domcast-player").player);
    const fonts = await p.evaluate(async () => {
      const { player, shadowRoot } = document.querySelector("domcast-player");
      await player.seek(800);
      const d = [...shadowRoot.querySelectorAll("iframe")].pop().contentDocument;
      const w = (id) => d.getElementById(id).getBoundingClientRect().width;
      return [Math.abs(w("a") - w("b")) < 1, w("a") < w("c") * 0.7];
    });
    // (Chrome warns of an unused preload a few seconds after the load, of an unusable one at once.)
    await p.waitForTimeout(500);
    ok = same(`${name} ${dir}`, {
      files: got.filter((u) => u === `/${name}${dir}f.dcast`).length,
      // Firefox's own, for any TransformStream (so any DecompressionStream) a page uses.
      logs: logs.filter((l) => !l.includes("execution of microtasks on this page was reordered")),
      fonts,
    }, { files: 1, logs: [], fonts: [true, true] }) && ok;
    await p.close();
  }
  return ok;
});
server.close();
