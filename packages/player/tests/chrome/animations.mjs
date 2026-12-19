// CSS animations and transitions are timed from the recording (the engine's start time and rate,
// `anims`; a transition's values and timing, `tr`), so playback, a seek that rebuilds, and live
// agree at any t. The replay starts no transition of its own (one starts from the style before a
// change: history a seek never has):
// - #fade runs `fade` (opacity 0 -> 1 over 1000 ms) from t=0: at t=800 its opacity is 0.8;
// - #tr gets a class at t=500 whose recorded transition runs opacity 0 -> 1 over 1000 ms: 0.3;
// - #own gets the same class with no transition recorded (live, none ran): end state, 1;
// - #paused runs `fade`, recorded paused at 250 ms: 0.25;
// - #self has `fade` paused by the page itself and no recording of it: it stays at its start, 0;
// - #late is added at t=600 running `fade`; its record only arrives at t=700 (read after the
//   change that started it): at t=650 both paths time it from its addition, 0.05;
// - #own2 runs `fade` from a class added at t=200 and is never recorded (older recordings,
//   injected CSS): it is timed from that change on every path, 0.6;
// - #delay runs `fade` after a 1000 ms delay with no fill: while the replay is paused in that
//   delay it must stay an animation the player can time, so a later seek forward (no rebuild)
//   reaches 0.5 at t=1500, as playback and a rebuild do.
// A scroll-driven animation (tests/fixtures/scroll-timeline.mjs) has no time: the player leaves it
// to the engine, which drives it from the replayed scroll offset (after a frame samples it), on
// every path, never paused, even with an `anims` record for it.
import { scrollTimelineFile } from "../fixtures/scroll-timeline.mjs";
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const css =
  "@keyframes fade{from{opacity:0}to{opacity:1}}" +
  "#fade,#paused,#self{animation:fade 1000ms linear both}#paused,#self{animation-play-state:paused}" +
  "#tr,#own{opacity:0;transition:opacity 1000ms linear}#tr.on,#own.on{opacity:1}" +
  "#delay{animation:fade 1000ms linear 1000ms}#late,#own2.go{animation:fade 1000ms linear both}div{width:50px;height:50px;background:#000}";
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[5, "style", {}, [[6, "#t", css]]]]], [4, "body", {}, [
  [10, "div", { id: "fade" }, []],
  [11, "div", { id: "tr" }, []],
  [12, "div", { id: "own" }, []],
  [13, "div", { id: "paused" }, []],
  [14, "div", { id: "self" }, []],
  [16, "div", { id: "own2" }, []],
  [17, "div", { id: "delay" }, []],
]]]]]];
const doc = makeDoc({ tree, anims: [[10, "fade", 0, 1], [13, "fade", 250, 0]] }, [
  [200, "mut", { epoch: 0, attr: [[16, "class", "go"]] }],
  [500, "mut", { epoch: 0, attr: [[11, "class", "on"], [12, "class", "on"]], tr: [{ id: 11, p: "opacity", t: 500, d: 1000, from: "0", to: "1" }] }],
  [600, "mut", { epoch: 0, add: [{ p: 4, prev: 16, n: [15, "div", { id: "late" }, []] }] }],
  [700, "mut", { epoch: 0, anim: [[15, "fade", [600, 1]]] }],
], 2000);
const { result } = await run({
  file: dcast(doc),
  body: `const op=()=>["fade","tr","own","paused","self"].map((i)=>Math.round(parseFloat(w.getComputedStyle(d.getElementById(i)).opacity)*100)/100);
await p.seek(0);await p.playUntil(800);r.play=op();
await p.seek(2000);await p.seek(800);r.seek=op();
await p.seek(300);await p.seek(800);r.forward=op();
const o=(i)=>Math.round(parseFloat(w.getComputedStyle(d.getElementById(i)).opacity)*100)/100;
await p.seek(0);await p.playUntil(650);r.late=[o("late")];await p.seek(2000);await p.seek(650);r.late.push(o("late"));
await p.playUntil(800);r.own2=[o("own2")];await p.seek(2000);await p.seek(800);r.own2.push(o("own2"));
await p.seek(0);await p.playUntil(1500);r.delay=[o("delay")];await p.seek(2000);await p.seek(1500);r.delay.push(o("delay"));
await p.seek(300);await p.seek(1500);r.delay.push(o("delay"));`,
});
expect("animations", result, {
  play: [0.8, 0.3, 1, 0.25, 0],
  seek: [0.8, 0.3, 1, 0.25, 0],
  forward: [0.8, 0.3, 1, 0.25, 0],
  late: [0.05, 0.05],
  own2: [0.6, 0.6],
  delay: [0.5, 0.5, 0.5],
});

const scroll = await run({
  file: scrollTimelineFile(),
  body: `const frame=()=>new Promise((k)=>requestAnimationFrame(()=>requestAnimationFrame(k)));
const sc=()=>d.getElementById("sc");
const o=async()=>{await frame();return [sc().scrollTop,Math.round(parseFloat(w.getComputedStyle(sc()).opacity)*100)/100,sc().getAnimations()[0].playState];};
await p.seek(0);r.start=await o();
await p.playUntil(800);r.play=await o();
await p.seek(2000);await p.seek(800);r.seek=await o();
await p.seek(300);await p.seek(1500);r.forward=await o();
await p.seek(0);await p.playUntil(1500);r.play2=await o();`,
});
expect("animations scroll-timeline", scroll.result, {
  start: [0, 0, "running"],
  play: [100, 0.25, "running"],
  seek: [100, 0.25, "running"],
  forward: [300, 0.75, "running"],
  play2: [300, 0.75, "running"],
});

// Every animation of the replay is timed, wherever it is and whatever state the viewer's clock
// left it in (verify --browser: "playback and seek reach different DOM"):
// - #sh runs `fade` inside a shadow root (a document's getAnimations() leaves those out): at
//   t=800 it is 0.8 on every path, not wherever the viewer's clock got it;
// - #short gets a class at t=500 that runs `fade` over 100 ms with no fill. Played at a rate
//   where one frame passes its end, the engine finishes it (and getAnimations() drops it) before
//   the frame clamped at t=550 times it: it must come back to 0.5, as a seek shows it.
const shadowCss = "@keyframes fade{from{opacity:0}to{opacity:1}}i{display:block;width:9px;height:9px;animation:fade 1000ms linear both}";
const tree2 = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[5, "style", {}, [[6, "#t", "@keyframes fade{from{opacity:0}to{opacity:1}}#short.go{animation:fade 100ms linear}"]]]]], [4, "body", {}, [
  [10, "x-host", {}, [[11, "#s", "open", [], [[12, "style", {}, [[13, "#t", shadowCss]]], [14, "i", { id: "sh" }, []]]]]],
  [20, "div", { id: "short" }, []],
]]]]]];
const doc2 = makeDoc({ tree: tree2 }, [[500, "mut", { epoch: 0, attr: [[20, "class", "go"]] }]], 2000);
const every = await run({
  file: dcast(doc2),
  body: `const o=(e)=>Math.round(parseFloat(w.getComputedStyle(e).opacity)*100)/100;
const sh=()=>d.querySelector("x-host").shadowRoot.getElementById("sh"),short=()=>d.getElementById("short");
await p.seek(0);await p.playUntil(800);r.shadow=[o(sh())];await p.seek(2000);await p.seek(800);r.shadow.push(o(sh()));
await p.seek(500);p.setRate(1000);await p.playUntil(550);p.setRate(1);r.short=[o(short())];
await p.seek(2000);await p.seek(550);r.short.push(o(short()));`,
});
expect("animations everywhere", every.result, { shadow: [0.8, 0.8], short: [0.5, 0.5] });
