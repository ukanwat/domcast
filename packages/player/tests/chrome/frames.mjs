// REVIEW-W25 M2 (player side): nodes inside recorded iframes share the file's one node-id space, so
// `inp`, `mut` and keyframe `inputs` apply inside frames exactly as in the top document.
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const frameDoc = { url: "https://e.test/f", title: "", vp: { w: 300, h: 100, dpr: 1 }, scroll: [0, 0], sheets: [], inputs: [{ id: 110, chk: true }],
  tree: [102, "#doc", {}, [[103, "#d", "html"], [104, "html", {}, [[105, "head", {}, []], [106, "body", {}, [
    [107, "input", { id: "fi" }, []], [108, "p", { id: "fp" }, []], [110, "input", { id: "fc", type: "checkbox" }, []]]]]]]] };
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, [
  [100, "iframe", { id: "fr", style: "width:300px;height:100px" }, [[101, "#f", frameDoc]]],
]]]]]];
const doc = makeDoc({ tree }, [
  [500, "inp", { epoch: 0, id: 107, val: "IFRAME INPUT" }],
  [600, "mut", { epoch: 0, add: [{ p: 108, prev: null, n: [109, "#t", "added"] }] }],
]);
const { result } = await run({
  file: dcast(doc),
  body: `const fd=()=>document.querySelector("#m iframe").contentDocument.getElementById("fr").contentDocument;
const st=()=>({val:fd().getElementById("fi").value,text:fd().getElementById("fp").textContent,chk:fd().getElementById("fc").checked});
await p.seek(0);r.t0=st();await p.seek(700);r.t700=st();`,
});
expect("frames", result, { t0: { val: "", text: "", chk: true }, t700: { val: "IFRAME INPUT", text: "added", chk: true } });
