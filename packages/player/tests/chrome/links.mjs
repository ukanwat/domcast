// REVIEW-W25 M9: a replay is a closed document. Clicking a recorded link (HTML <a>, SVG <a>,
// middle click, a link inside a shadow root) never navigates the replay frame or requests the live
// site; the player reports it as player.on("link"). Clicks don't toggle recorded form state.
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, [
  [10, "a", { id: "a1", href: "/link?html" }, [[11, "#t", "html link"], [12, "span", { id: "inner" }, [[13, "#t", "inner"]]]]],
  [20, "svg", { width: "50", height: "20" }, [[21, "a", { id: "a2", href: "/link?svg" }, [[22, "rect", { id: "r", width: "50", height: "20" }, []]]]]],
  [30, "a", { id: "a3", href: "https://live.example/x", target: "_blank" }, [[31, "#t", "new tab"]]],
  [40, "input", { id: "cb", type: "checkbox" }, []],
  [50, "x-host", {}, [[51, "#s", "open", [], [[52, "a", { id: "a4", href: "/link?shadow" }, [[53, "#t", "shadow link"]]]]]]],
]]]]]];
const doc = makeDoc({ tree, url: "http://127.0.0.1:1/app/", inputs: [{ id: 40, chk: true }] });
const port = Number(process.env.LINK_PORT || 0);
const { result, requests } = await run({
  file: dcast(doc),
  body: `const links=[];p.on("link",e=>links.push(e.href+"#"+e.nodeId));
p.setCopyMode(true);
d.getElementById("inner").click();
d.getElementById("r").dispatchEvent(new MouseEvent("click",{bubbles:true,composed:true,cancelable:true}));
d.getElementById("a3").dispatchEvent(new MouseEvent("auxclick",{bubbles:true,cancelable:true,button:1}));
d.querySelector("x-host").shadowRoot.getElementById("a4").click();
d.getElementById("cb").click();
await new Promise(s=>setTimeout(s,1500));
const f2=document.querySelector("#m iframe");
r.links=links;r.stillReplay=!!f2.contentDocument&&!!f2.contentDocument.getElementById("a1");
r.checked=f2.contentDocument&&f2.contentDocument.getElementById("cb").checked;`,
});
expect("links", { ...result, requests: requests.filter((u) => u !== "/favicon.ico") }, {
  links: ["http://127.0.0.1:1/link?html#10", "http://127.0.0.1:1/link?svg#21", "https://live.example/x#30", "http://127.0.0.1:1/link?shadow#52"],
  stillReplay: true,
  checked: true,
  requests: [],
});
