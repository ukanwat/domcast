// REVIEW-W25 M5: interaction pseudo-classes replay from the recorded state in a raw `rec` file (no
// `opt` pass): :hover from the recorded hover chain, :focus / :focus-within from the recorded focus,
// :focus-visible only when recorded as visible, :active on the pressed element and its ancestors,
// :defined from the recorded definedness. Media queries, strings, escaped class names and states
// after pseudo-elements are left alone.
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const css = `.b:hover{color:rgb(255,0,0)}
.f:focus{color:rgb(0,0,255)}.f:focus-visible{outline:3px solid rgb(0,255,0)}
.w:focus-within{background-color:rgb(1,2,3)}
.act:active{color:rgb(9,9,9)}
@media (hover:hover){.m{color:rgb(4,5,6)}}
.hover\\:u:hover{color:rgb(7,7,7)}
::-webkit-scrollbar-thumb:hover,.l:hover{color:rgb(8,8,8)}
[title=":hover"]{color:rgb(10,10,10)}
:not(:defined){color:rgb(11,11,11)}`;
const el = (id, tag, attrs, kids = []) => [id, tag, attrs, kids];
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, [
  el(10, "div", { id: "w", class: "w" }, [el(11, "button", { id: "b", class: "b" }), el(12, "input", { id: "f", class: "f" })]),
  el(13, "a", { id: "act", class: "act" }, [el(14, "span", { id: "in" }, [[21, "#t", "press"]])]),
  el(15, "span", { id: "m", class: "m" }), el(16, "span", { id: "u", class: "hover:u" }), el(17, "span", { id: "l", class: "l" }),
  el(18, "span", { id: "t", title: ":hover" }), el(19, "x-el", { id: "x", "data-dc-undefined": "" }), el(20, "y-el", { id: "y" }),
]]]]]];
const doc = makeDoc({ sheets: [{ id: 1, css }], tree }, [
  [500, "ptr", { epoch: 0, k: "m", x: 5, y: 5, hover: [2, 4, 10, 11, 16, 17], focus: 12 }],
  [600, "ptr", { epoch: 0, k: "d", x: 5, y: 5, id: 14 }],
  [800, "ptr", { epoch: 0, k: "m", x: 5, y: 5, focus: 12, fv: true }],
  [900, "ptr", { epoch: 0, k: "u", x: 5, y: 5, hover: [] }],
]);
const { result } = await run({
  file: dcast(doc),
  body: `const st=()=>{const q=id=>w.getComputedStyle(d.getElementById(id));return {b:q("b").color,f:q("f").color,
fv:q("f").outlineColor+" "+q("f").outlineStyle,w:q("w").backgroundColor,act:q("act").color,u:q("u").color,l:q("l").color,
t:q("t").color,x:q("x").color,y:q("y").color};};
await p.seek(300);r.t300=st();await p.seek(700);r.t700=st();await p.seek(850);r.t850=st();await p.seek(1000);r.t1000=st();
r.media=[...d.querySelector("style[data-dc-sheet]").sheet.cssRules].find(x=>x.media)?.conditionText;`,
});
const base = { b: "rgb(0, 0, 0)", f: "rgb(0, 0, 0)", fv: "rgb(0, 0, 0) none", w: "rgba(0, 0, 0, 0)", act: "rgb(0, 0, 0)", u: "rgb(0, 0, 0)", l: "rgb(0, 0, 0)", t: "rgb(10, 10, 10)", x: "rgb(11, 11, 11)", y: "rgb(0, 0, 0)" };
const pressed = { ...base, b: "rgb(255, 0, 0)", f: "rgb(0, 0, 255)", w: "rgb(1, 2, 3)", act: "rgb(9, 9, 9)", u: "rgb(7, 7, 7)", l: "rgb(8, 8, 8)", fv: "rgb(0, 0, 255) none" };
expect("pseudo-state", result, {
  t300: base,
  t700: pressed,
  t850: { ...pressed, fv: "rgb(0, 255, 0) solid" },
  t1000: { ...base, f: "rgb(0, 0, 255)", w: "rgb(1, 2, 3)", fv: "rgb(0, 255, 0) solid" },
  media: "(hover: hover)",
});
