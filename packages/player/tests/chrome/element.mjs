// The shipped bundle's <domcast-player> (what `domcast export` / `domcast play` embed) works in
// real Chrome after minification and private-name mangling: controls render, search finds and
// jumps, play/pause toggles. (tests/element.test.ts covers src/ under jsdom.)
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, [[5, "p", { id: "t" }, [[6, "#t", "start"]]]]]]]]];
const doc = makeDoc({ tree }, [[1200, "mut", { epoch: 0, txt: [[6, "quantum leap"]] }]], 5000);
const { result } = await run({
  file: dcast(doc),
  body: `const url=URL.createObjectURL(new Blob([b]));const el=document.createElement("domcast-player");
el.setAttribute("controls","");el.setAttribute("search","");el.setAttribute("copy-mode","");el.style.cssText="display:flex;width:600px;height:300px";
el.setAttribute("src",url);document.body.appendChild(el);
for(let k=0;k<100&&!el.player;k++)await new Promise(s=>setTimeout(s,50));
const sr=el.shadowRoot,btn=l=>sr.querySelector('button[aria-label="'+l+'"]');
r.buttons=[...sr.querySelectorAll(".bar button")].filter(x=>!x.hidden).map(x=>x.getAttribute("aria-label"));
r.barShown=sr.querySelector(".bar").getBoundingClientRect().height>0;
btn("Search timeline").click();const si=sr.querySelector(".sinput");si.value="quantum";si.dispatchEvent(new Event("input"));
await new Promise(s=>setTimeout(s,300));r.count=sr.querySelector(".scount").textContent;r.time=sr.querySelector(".time").textContent;
r.text=sr.querySelector("iframe").contentDocument.getElementById("t").textContent;
btn("Play").click();await new Promise(s=>setTimeout(s,100));r.playLabel=sr.querySelector(".bar button").getAttribute("aria-label");`,
});
expect("element", result, {
  buttons: ["Play", "Playback speed", "Toggle text copy mode", "Search timeline"],
  barShown: true, count: "1/1", time: "0:01 / 0:05", text: "quantum leap", playLabel: "Pause",
});
