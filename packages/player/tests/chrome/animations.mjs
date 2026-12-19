// CSS animations and transitions are timed from the recording (the engine's start time and rate,
// `anims`; a transition's values and timing, `tr`), so playback, a seek that rebuilds, and live
// agree at any t. The replay starts no transition of its own (one starts from the style before a
// change: history a seek never has):
// - #fade runs `fade` (opacity 0 -> 1 over 1000 ms) from t=0: at t=800 its opacity is 0.8;
// - #tr gets a class at t=500 whose recorded transition runs opacity 0 -> 1 over 1000 ms: 0.3;
// - #own gets the same class with no transition recorded (live, none ran): end state, 1;
// - #paused runs `fade`, recorded paused at 250 ms: 0.25;
// - #self has `fade` paused by the page itself and no recording of it: it stays at its start, 0.
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const css =
  "@keyframes fade{from{opacity:0}to{opacity:1}}" +
  "#fade,#paused,#self{animation:fade 1000ms linear both}#paused,#self{animation-play-state:paused}" +
  "#tr,#own{opacity:0;transition:opacity 1000ms linear}#tr.on,#own.on{opacity:1}" +
  "div{width:50px;height:50px;background:#000}";
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[5, "style", {}, [[6, "#t", css]]]]], [4, "body", {}, [
  [10, "div", { id: "fade" }, []],
  [11, "div", { id: "tr" }, []],
  [12, "div", { id: "own" }, []],
  [13, "div", { id: "paused" }, []],
  [14, "div", { id: "self" }, []],
]]]]]];
const doc = makeDoc({ tree, anims: [[10, "fade", 0, 1], [13, "fade", 250, 0]] }, [
  [500, "mut", { epoch: 0, attr: [[11, "class", "on"], [12, "class", "on"]], tr: [{ id: 11, p: "opacity", t: 500, d: 1000, from: "0", to: "1" }] }],
], 2000);
const { result } = await run({
  file: dcast(doc),
  body: `const op=()=>["fade","tr","own","paused","self"].map((i)=>Math.round(parseFloat(w.getComputedStyle(d.getElementById(i)).opacity)*100)/100);
await p.seek(0);await p.playUntil(800);r.play=op();
await p.seek(2000);await p.seek(800);r.seek=op();
await p.seek(300);await p.seek(800);r.forward=op();`,
});
expect("animations", result, {
  play: [0.8, 0.3, 1, 0.25, 0],
  seek: [0.8, 0.3, 1, 0.25, 0],
  forward: [0.8, 0.3, 1, 0.25, 0],
});
