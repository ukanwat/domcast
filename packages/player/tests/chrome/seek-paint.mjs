// REVIEW-W25 M7: `await seek()` means the frame is complete. Right after it resolves, the canvas
// shows the latest recorded frame at that time (not blank, never an older frame drawn late after a
// newer seek) at its live size, and <img> elements are decoded. (Without scripts a <canvas> renders
// as its fallback content, so drawing into it showed nothing; see baseCss.)
import { deflateSync, crc32 } from "node:zlib";
import { dcast, expect, makeDoc, run } from "./harness.mjs";

/** A w×h RGB PNG; `px(x, y)` gives [r, g, b]. */
function png(w, h, px) {
  const raw = Buffer.alloc((w * 3 + 1) * h);
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) raw.set(px(x, y), y * (w * 3 + 1) + 1 + x * 3);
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
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", ihdr), chunk("IDAT", deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]);
}
let seed = 1;
const noise = () => ((seed = (seed * 1103515245 + 12345) >>> 0) >>> 24);
const assets = {
  red: { bytes: png(100, 100, () => [255, 0, 0]), mime: "image/png" },
  green: { bytes: png(100, 100, () => [0, 255, 0]), mime: "image/png" },
  big: { bytes: png(1600, 1600, () => [noise(), noise(), noise()]), mime: "image/png" },
};
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, [
  [10, "canvas", { id: "c", width: "100", height: "100" }, []],
  [12, "img", { id: "i", src: "dcast://a/big", loading: "lazy", style: "width:300px;height:300px" }, []],
]]]]]];
const doc = makeDoc({ tree }, [
  [100, "can", { epoch: 0, id: 10, asset: "red", w: 100, h: 100 }],
  [200, "can", { epoch: 0, id: 10, asset: "green", w: 100, h: 100 }],
]);
const { result } = await run({
  file: dcast(doc, assets),
  png: process.env.PNG_DIR ? `${process.env.PNG_DIR}/seek-paint.png` : undefined,
  // What the canvas *displays*: in the scriptless replay that is its background image, read
  // synchronously as the decoded bitmap the player painted (a fetch would wait for it).
  body: `const cv=()=>document.querySelector("#m iframe").contentDocument.getElementById("c");
const shown=()=>{const c=cv(),bg=c.ownerDocument.defaultView.getComputedStyle(c).backgroundImage;
 const u=(bg.match(/url\\("([^"]+)"\\)/)||[])[1];if(!u)return null;const im=new Image();im.src=u;
 if(!im.complete)return "not decoded";const k=document.createElement("canvas");k.width=k.height=1;const x=k.getContext("2d");
 x.drawImage(im,50,50,1,1,0,0,1,1);return Array.from(x.getImageData(0,0,1,1).data.slice(0,3));};
const box=()=>{const b=cv().getBoundingClientRect();return [b.width,b.height];};
const img=()=>{const i=document.querySelector("#m iframe").contentDocument.getElementById("i");return i.complete&&i.naturalWidth;};
await p.seek(250);r.t250=shown();r.box=box();r.img=img();
p.seek(2900);await p.seek(150);r.t150=shown();
await p.seek(50);r.t50=shown();await p.seek(250);r.again250=shown();`,
});
expect("seek-paint", result, { t250: [0, 255, 0], box: [100, 100], img: 1600, t150: [255, 0, 0], t50: null, again250: [0, 255, 0] });
