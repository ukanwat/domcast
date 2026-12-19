// A recorded <canvas> keeps its live layout box. The replay runs without scripts, where Chrome
// renders <canvas> as its fallback content (an empty inline box, 0×18), shifting everything below
// it. The same markup is laid out live (scripts on) next to the replay and every box compared,
// plus stacking: a fixed header over the canvas stays on top (the canvas makes no stacking context).
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const css = "#hdr{position:fixed;top:0;left:0;width:300px;height:30px}body{margin:8px;font:16px sans-serif}.wrap{width:400px}.blk{display:block}.h40{height:40px}.w50{width:50%}";
const cases = [
  ["c1", { width: "200", height: "80" }],
  ["c2", {}],
  ["c3", { width: "200", height: "80", style: "width:100%" }],
  ["c4", { width: "200", height: "80", class: "blk" }],
  ["c5", { width: "200", height: "80", class: "h40" }],
  ["c6", { width: "300", height: "100", class: "w50 blk" }],
];
let id = 10;
const kids = [];
const html = [];
for (const [cid, attrs] of cases) {
  kids.push([id++, "div", { class: "wrap" }, [[id++, "canvas", { id: cid, ...attrs }, [[id++, "#t", "fallback"]]], [id++, "p", { id: `${cid}p` }, [[id++, "#t", "below"]]]]]);
  html.push(`<div class="wrap"><canvas id="${cid}" ${Object.entries(attrs).map(([k, v]) => `${k}="${v}"`).join(" ")}>fallback</canvas><p id="${cid}p">below</p></div>`);
}
kids.unshift([id++, "div", { id: "hdr" }, []]);
html.unshift('<div id="hdr"></div>');
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, kids]]]]];
const doc = makeDoc({ sheets: [{ id: 1, css }], tree, vp: { w: 800, h: 1200, dpr: 1 } });
const ids = cases.flatMap(([c]) => [c, `${c}p`]);
const { result } = await run({
  file: dcast(doc),
  size: [800, 1200],
  body: `const live=document.createElement("iframe");live.style.cssText="position:absolute;left:0;top:0;width:800px;height:1200px;visibility:hidden;border:0";
live.srcdoc=${JSON.stringify(`<!doctype html><style>${css}</style>${html.join("")}`)};
await new Promise(s=>{live.onload=s;document.body.appendChild(live);});
const box=(dd,i)=>{const b=dd.getElementById(i).getBoundingClientRect();return [b.x,b.y,b.width,b.height].map(Math.round).join(",");};
r.live={top:live.contentDocument.elementFromPoint(20,20).id};r.replay={top:d.elementFromPoint(20,20).id};for(const i of ${JSON.stringify(ids)}){r.live[i]=box(live.contentDocument,i);r.replay[i]=box(d,i);}`,
});
const want = { top: result.live?.top };
for (const i of ids) want[i] = result.live?.[i];
console.log("  live:", JSON.stringify(result.live));
expect("canvas-box", result.replay || {}, want);
