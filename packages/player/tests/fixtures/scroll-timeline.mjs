// A scroll-driven animation (`animation-timeline: scroll(self)`): #sc fades in over its own scroll
// range (400 px), and is scrolled to 100 at t=400 and to 300 at t=1200, so its opacity follows its
// scroll offset: 0, then 0.25, then 0.75. It has no time. The keyframe also carries an `anims`
// record for it, as recordings made before the recorder skipped scroll-driven animations do: the
// player must not time it from that record (setting a time on it throws).
import { dcast, makeDoc } from "../chrome/harness.mjs";

const css =
  "@keyframes reveal{from{opacity:0}to{opacity:1}}" +
  "#sc{width:200px;height:100px;overflow:auto;animation:reveal linear both;animation-timeline:scroll(self)}" +
  "#in{height:500px;background:#000}";
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[5, "style", {}, [[6, "#t", css]]]]], [4, "body", {}, [
  [20, "div", { id: "sc" }, [[21, "div", { id: "in" }, []]]],
]]]]]];

export const scrollTimelineDoc = makeDoc({ tree, anims: [[20, "reveal", -350, 1]] }, [
  [400, "scr", { epoch: 0, id: 20, x: 0, y: 100 }],
  [1200, "scr", { epoch: 0, id: 20, x: 0, y: 300 }],
], 2000);

export const scrollTimelineFile = () => dcast(scrollTimelineDoc);
