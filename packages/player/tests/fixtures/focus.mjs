// Focus is state: at t the replay shows the last focus or blur at or before t in that document.
// - 100: #a focused (focus ring); 200: a pointer move without `focus` leaves it focused;
// - 500: a keyframe of the same document that does not re-state the focus (older recordings):
//   a seek that rebuilds from it still has #a focused;
// - 700: #b focused; 900: blur (`focus: 0`, the document): nothing focused;
// - 1000: #a focused again; 1200: a navigation (new document, the same node ids): nothing focused.
import { dcast, makeDoc } from "../chrome/harness.mjs";

const css = "input{display:block;width:200px;height:30px;margin:10px}.dc-focus-visible{outline:3px solid red}";
const tree = (title) => [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[5, "style", {}, [[6, "#t", css]]], [7, "title", {}, [[8, "#t", title]]]]], [4, "body", {}, [
  [10, "input", { id: "a" }, []],
  [11, "input", { id: "b" }, []],
]]]]]];
const frame = (title) => ({ url: "https://e.test/", title, vp: { w: 800, h: 500, dpr: 1 }, scroll: [0, 0], sheets: [], tree: tree(title) });
const ptr = (epoch, extra) => ({ epoch, k: "m", x: 5, y: 5, ...extra });

export const focusDoc = makeDoc({ tree: tree("one") }, [
  [100, "ptr", ptr(0, { focus: 10, fv: true })],
  [200, "ptr", ptr(0, {})],
  [500, "kf", { epoch: 0, frame: frame("one") }],
  [700, "ptr", ptr(0, { focus: 11, fv: true })],
  [900, "ptr", ptr(0, { focus: 0 })],
  [1000, "ptr", ptr(0, { focus: 10, fv: true })],
  [1200, "nav", { epoch: 1, kind: "load", url: "https://e.test/", title: "two" }],
  [1200, "kf", { epoch: 1, frame: frame("two") }],
  [1300, "ptr", ptr(1, {})],
], 1500);

/** The focused element's id (with "+fv" when it shows a focus ring) at each time. */
export const focusWant = { 50: "", 150: "a+fv", 300: "a+fv", 600: "a+fv", 800: "b+fv", 950: "", 1100: "a+fv", 1250: "", 1400: "" };

export const focusFile = () => dcast(focusDoc);
