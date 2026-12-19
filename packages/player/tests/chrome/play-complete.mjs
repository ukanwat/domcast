// Playback and seek show the same frame at t, and both resolve only once it is complete. Each of
// these made `verify --browser` report "playback and seek reach different DOM":
// - playUntil(t) resolved when the clock got there, its canvas still without its picture;
// - a video's recorded box style that lost a property (`visibility: hidden`, its view shown again)
//   kept it in playback: styles were set on top of each other, never taken back;
// - CSS transitions ran inside shadow trees (the player's "a replay starts none" rule stopped at
//   the document), and in a document whose page says `transition: ... !important`;
// - of two recorded transitions of one property, the one recorded last won, not the one started last.
import { deflateSync, crc32 } from "node:zlib";
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const page = (body, head = []) => [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, head], [4, "body", {}, body]]]]];

// A large PNG (noise: it takes a while to decode).
const png = (w, h) => {
  const chunk = (type, data) => {
    const b = Buffer.alloc(12 + data.length);
    b.writeUInt32BE(data.length, 0);
    b.write(type, 4, "latin1");
    data.copy(b, 8);
    b.writeUInt32BE(crc32(b.subarray(4, 8 + data.length)), 8 + data.length);
    return b;
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr.set([8, 2, 0, 0, 0], 8);
  const raw = Buffer.alloc((w * 3 + 1) * h);
  for (let i = 0, x = 1; i < raw.length; i++) raw[i] = i % (w * 3 + 1) ? (x = (x * 16807) % 2147483647) & 255 : 0;
  return Buffer.concat([Buffer.from("89504e470d0a1a0a", "hex"), chunk("IHDR", ihdr), chunk("IDAT", deflateSync(raw, { level: 1 })), chunk("IEND", Buffer.alloc(0))]);
};
const canvas = await run({
  file: dcast(makeDoc({ tree: page([[10, "canvas", { id: "c", width: "1600", height: "1200" }, []]]) }, [[500, "can", { epoch: 0, id: 10, w: 1600, h: 1200, asset: "pic" }]]), { pic: { bytes: png(1600, 1200), mime: "image/png" } }),
  body: `const has=()=>d.getElementById("c").style.backgroundImage.startsWith("url(");p.setRate(16);
await p.playUntil(600);r.play=has();await p.seek(0);await p.seek(600);r.seek=has();`,
});
expect("playUntil resolves with its picture", canvas.result, { play: true, seek: true });

// The page's own inline style (opacity) shows again where the recorded box style no longer covers it.
const video = await run({
  file: dcast(
    makeDoc({ tree: page([[10, "video", { id: "v", style: "opacity: 0.5" }, []]]), vstyle: [[10, "opacity:1;visibility:hidden;width:120px"]] }, [
      [500, "mut", { epoch: 0, vstyle: [[10, "height:50px;width:120px"]] }],
    ]),
  ),
  body: `const o=()=>{const e=d.getElementById("v"),c=w.getComputedStyle(e);return [c.visibility,c.opacity,c.width,c.height,e.getAttribute("style")]};
await p.seek(0);r.before=o().slice(0,2);await p.playUntil(800);const x=o();await p.seek(3000);await p.seek(800);r.play=x.slice(0,4);r.same=x.join()===o().join();`,
});
expect("a video's box style is the state at t", video.result, { before: ["hidden", "1"], play: ["visible", "0.5", "120px", "50px"], same: true });

const css = "i{display:block;height:10px;transition:height 5s linear}i.go{height:100px}";
const shadow = await run({
  file: dcast(
    makeDoc({ tree: page([[10, "x-host", {}, [[11, "#s", "closed", [], [[12, "style", {}, [[13, "#t", css]]], [14, "i", {}, []]]]]], [20, "i", { id: "imp" }, []]], [[5, "style", {}, [[6, "#t", css.replace("linear", "linear!important")]]]]) }, [
      [500, "mut", { epoch: 0, attr: [[14, "class", "go"], [20, "class", "go"]] }],
    ]),
  ),
  body: `const els=()=>[d.querySelector("x-host").shadowRoot.querySelector("i"),d.getElementById("imp")];
els().map((e)=>e.offsetHeight);const o=()=>els().map((e)=>[e.offsetHeight,e.getAnimations().length]);
await p.playUntil(800);r.play=o();await p.seek(3000);await p.seek(800);r.seek=o();`,
});
expect("no transition starts in a replay", shadow.result, { play: [[100, 0], [100, 0]], seek: [[100, 0], [100, 0]] });

// The later transition (t=300, to 0.5) recorded before the earlier one it replaced (t=100, to 0.1).
const tr = (t, v) => ({ id: 10, p: "opacity", t, d: 2000, from: v, to: v });
const order = await run({
  file: dcast(makeDoc({ tree: page([[10, "p", { id: "t" }, []]]), trans: [tr(300, "0.5"), tr(100, "0.1")] })),
  body: `const o=()=>w.getComputedStyle(d.getElementById("t")).opacity;await p.seek(200);r.first=o();await p.playUntil(600);r.play=o();await p.seek(2900);await p.seek(600);r.seek=o();`,
});
expect("the transition started last applies", order.result, { first: "0.1", play: "0.5", seek: "0.5" });
