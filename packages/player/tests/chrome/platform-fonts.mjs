// Real-Chrome check of platform fonts (SCHEMA.md §3.3; jsdom has no fonts or layout): a frame's
// `fonts` maps the page's family names to packed faces and the replay lays text out with them,
// whatever the viewer's own fonts: a generic keyword (in a sheet and in a style attribute) uses
// its "dc-<generic>" face, a name the recorded platform lacked is shadowed so the list moves on,
// the page's own @font-face for a family wins over the recorded one, a bare `monospace` keeps
// CSS's fixed-font size, and `mut.fonts` restates the rules.
// Run: pnpm build && node tests/chrome/platform-fonts.mjs  (CHROME=path, FONT=a .ttf, CHROME_NO_SANDBOX=1 inside sandboxes)
import crypto from "node:crypto";
import fs from "node:fs";
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const fontPath = [process.env.FONT, "/System/Library/Fonts/Supplemental/Andale Mono.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf"].find((p) => p && fs.existsSync(p));
if (!fontPath) {
  console.log("skipped: no .ttf font found (set FONT)");
  process.exit(0);
}
const bytes = fs.readFileSync(fontPath);
const h = crypto.createHash("sha256").update(bytes).digest("hex").slice(0, 16);
const face = (family) => `@font-face{font-family:${family};src:local("dc-none"),url("dcast://a/${h}");font-weight:400;font-style:normal}`;
const fonts = face('"dc-sans-serif"') + face('"dc-system-ui"') + face('"Verdana"') + '@font-face{font-family:"nosuchfont";src:local("dc-none")}' + face('"dc-serif"');
const css =
  `@font-face{font-family:Probe;src:url("dcast://a/${h}")}@font-face{font-family:Verdana;src:url("dcast://a/${h}");size-adjust:50%}` +
  "span{font-size:20px;white-space:nowrap}#ref{font-family:Probe}#gen{font-family:Arial-Nope,sans-serif}#gone{font-family:NoSuchFont,serif}" +
  "#page{font-family:Verdana,cursive}#cur{font-family:cursive}pre{font-family:monospace;margin:0}";
const T = "The quick brown fox, 0123";
let n = 200;
const s = (id, attrs = {}) => [n++, "span", { id, ...attrs }, [[n++, "#t", T]]];
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[4, "style", {}, [[5, "#t", css]]]]], [6, "body", {}, [
  s("ref"), [7, "br", {}, []], s("gen"), [8, "br", {}, []], s("attr", { style: "font-family:system-ui" }), [9, "br", {}, []],
  s("gone"), [10, "br", {}, []], s("page"), [11, "br", {}, []], s("cur"), [12, "pre", { id: "pre" }, [[13, "#t", "bare monospace"]]],
]]]]]];
const doc = makeDoc({ tree, fonts }, [[700, "mut", { epoch: 0, fonts: fonts + face('"dc-cursive"') }]]);
const { result } = await run({
  file: dcast(doc, { [h]: { bytes, mime: "font/ttf" } }),
  body: `const st=async()=>{await d.fonts.ready;const w=(id)=>Math.round(d.getElementById(id).getBoundingClientRect().width*100)/100;const ref=w("ref");
return {gen:w("gen")===ref,attr:w("attr")===ref,gone:w("gone")===ref,page:w("page")<ref*0.75,cur:w("cur")===ref,pre:getComputedStyle(d.getElementById("pre")).fontSize};};
await p.seek(0);r.t0=await st();await p.seek(800);r.t800=await st();`,
});
// "gone": NoSuchFont is shadowed (never loads), so the list moves on to serif = the packed face.
// "page": the page's own @font-face Verdana (the same bytes at half size) wins over the recorded
// Verdana face. "cur": the viewer's cursive at t=0, the packed face once mut.fonts maps it.
expect("platform fonts", result, {
  t0: { gen: true, attr: true, gone: true, page: true, cur: false, pre: "13px" },
  t800: { gen: true, attr: true, gone: true, page: true, cur: true, pre: "13px" },
});
