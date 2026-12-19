// Layout state the DOM doesn't carry comes from the recording, never from the replay's own
// rendering history:
// - a `content-visibility: auto` element is laid out at its recorded box (`sizes`), even though
//   the replay, seeking straight to a scrolled position, never rendered it (live, it had rendered
//   at 600px; its placeholder is 100px);
// - scroll offsets are recorded state: content inserted above the viewport doesn't move the
//   replay's scroll (live scroll anchoring already shows up in the recorded `scr` events), and
//   playback reaches the same offsets as a seek;
// - the recorded scrollbar gutter is the document scroller's only: with none recorded, an inner
//   `scrollbar-gutter: stable` scroller still reserves its own.
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", { style: "margin:0" }, [
  [10, "div", { id: "top" }, []],
  [11, "div", { id: "cv", style: "content-visibility:auto;contain-intrinsic-height:auto 100px;padding:10px;border:5px solid" }, [
    [12, "div", { style: "height:570px" }, []],
  ]],
  [13, "div", { id: "after", style: "height:4000px" }, [[14, "#t", "below"]]],
  [16, "div", { id: "inner", style: "position:fixed;top:0;left:0;width:200px;height:100px;overflow:auto;scrollbar-gutter:stable" }, [[17, "div", { style: "height:400px" }, []]]],
]]]]]];
const doc = makeDoc({ tree, scroll: [0, 2000], scrollbar: 0, sizes: [[11, 800, 600]] }, [
  [300, "mut", { epoch: 0, add: [{ p: 10, prev: null, n: [15, "div", { style: "height:400px" }, []] }] }],
], 1000);
const { result } = await run({
  file: dcast(doc),
  body: `const after=()=>Math.round(d.getElementById("after").getBoundingClientRect().top);
const frames=()=>new Promise((res)=>{let n=0;const f=()=>++n>3?res():requestAnimationFrame(f);f();});
await p.seek(100);await frames();r.seek100={y:w.scrollY,after:after()};
await p.seek(400);await frames();r.seek400={y:w.scrollY,after:after()};
await p.seek(0);await p.playUntil(400);await frames();r.play400={y:w.scrollY,after:after()};
const inner=d.getElementById("inner");r.innerGutter=inner.offsetWidth-inner.clientWidth>0;`,
});
// #after starts at 600 (the recorded box), then at 1000 once 400px are inserted above it.
expect("layout-state", result, {
  seek100: { y: 2000, after: -1400 },
  seek400: { y: 2000, after: -1000 },
  play400: { y: 2000, after: -1000 },
  innerGutter: true,
});
