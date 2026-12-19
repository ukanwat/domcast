// REVIEW-W25 M1: top-layer state is authoritative. A recorded modal <dialog> (whose tree carries the
// open="" that showModal() set) replays as :modal with its ::backdrop, centred; popovers open; both
// leave and re-enter the top layer as recorded, seeking both ways.
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, [
  [10, "p", {}, [[11, "#t", "page"]]],
  [14, "dialog", { id: "dlg", open: "" }, [[15, "#t", "modal"]]],
  [16, "div", { id: "pop", popover: "" }, [[17, "#t", "pop"]]],
]]]]]];
const css = "dialog{width:200px;height:100px;border:0;padding:0}dialog::backdrop{background:rgb(255,0,0)}#pop{inset:auto;top:0;left:0;margin:0}";
const top = [{ id: 14, kind: "dialog-modal" }, { id: 16, kind: "popover" }];
const doc = makeDoc({ sheets: [{ id: 1, css }], topLayer: top, tree }, [
  [1000, "mut", { epoch: 0, attr: [[14, "open", null]], top: [] }],
  [2000, "mut", { epoch: 0, attr: [[14, "open", ""]], top }],
]);
const { result } = await run({
  file: dcast(doc),
  png: process.env.PNG_DIR ? `${process.env.PNG_DIR}/top-layer.png` : undefined,
  body: `const st=k=>{const g=d.getElementById("dlg"),pp=d.getElementById("pop");r[k]={modal:g.matches(":modal"),open:g.open,pop:pp.matches(":popover-open"),
 backdrop:w.getComputedStyle(g,"::backdrop").backgroundColor,centred:Math.abs(g.getBoundingClientRect().top-(w.innerHeight-100)/2)<2};};
await p.seek(0);st("t0");await p.seek(1500);st("t1500");await p.seek(2500);st("t2500");await p.seek(500);st("back500");`,
});
const on = { modal: true, open: true, pop: true, backdrop: "rgb(255, 0, 0)", centred: true };
const off = { modal: false, open: false, pop: false };
const strip = (o) => o && { modal: o.modal, open: o.open, pop: o.pop };
expect("top-layer", { ...result, t1500: strip(result.t1500) }, { t0: on, t1500: off, t2500: on, back500: on });
