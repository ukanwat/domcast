// The recorded color scheme is the page's *preference* (prefers-color-scheme), and the scrollbar
// gutter is per document. Live, a document that declares no `color-scheme` renders light (black
// text) even under a dark preference, while `prefers-color-scheme` queries and `color-scheme:
// light dark` documents follow the preference in every frame. The replay must not force the
// recorded scheme or the top document's gutter into documents that didn't have them.
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const mq = "@media (prefers-color-scheme:dark){.q{background-color:rgb(1,2,3)}}";
const sub = (id, css, pid) => ({
  url: "https://e.test/f", title: "", vp: { w: 300, h: 100, dpr: 1 }, scroll: [0, 0], sheets: [{ id, css }],
  tree: [id * 10, "#doc", {}, [[id * 10 + 1, "#d", "html"], [id * 10 + 2, "html", {}, [[id * 10 + 3, "head", {}, []], [id * 10 + 4, "body", {}, [[id * 10 + 5, "p", { id: pid, class: "q" }, [[id * 10 + 6, "#t", "x"]]]]]]]]],
});
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, [
  [5, "p", { id: "rt", class: "q" }, [[6, "#t", "root"]]],
  [7, "iframe", { id: "f1" }, [[8, "#f", sub(50, mq, "t1")]]],
  [9, "iframe", { id: "f2" }, [[11, "#f", sub(60, ":root{color-scheme:light dark}" + mq, "t2")]]],
]]]]]];
const doc = makeDoc({ tree, colorScheme: "dark", scrollbar: 15, sheets: [{ id: 1, css: mq }] });
doc.meta.colorScheme = "dark";
const { result } = await run({
  file: dcast(doc),
  body: `await p.seek(0);
const st=(dd,id)=>{const ww=dd.defaultView,e=dd.getElementById(id);return {color:ww.getComputedStyle(e).color,mq:ww.getComputedStyle(e).backgroundColor,gutter:ww.getComputedStyle(dd.documentElement).scrollbarGutter};};
const sd=id=>d.getElementById(id).contentDocument;
r.root=st(d,"rt");r.f1=st(sd("f1"),"t1");r.f2=st(sd("f2"),"t2");`,
});
const pref = "rgb(1, 2, 3)";
expect("color-scheme", result, {
  root: { color: "rgb(0, 0, 0)", mq: pref, gutter: "stable" },
  f1: { color: "rgb(0, 0, 0)", mq: pref, gutter: "auto" },
  f2: { color: "rgb(255, 255, 255)", mq: pref, gutter: "auto" },
});
