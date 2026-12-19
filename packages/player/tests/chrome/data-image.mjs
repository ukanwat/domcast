// data: images replay exactly as live (no sanitizer, asset-rewrite or CSP loss), including the
// core fixture dashboard.dcast's logo, whose PNG is corrupt (bad IDAT CRC, truncated zlib): Chrome
// decodes it to 16x16 fully transparent pixels live and in the replay alike. Guard test: the
// player already handled these; it compares each image's decoded size and pixels with live.
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const imgs = {
  corrupt: { src: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAYAAAAf8/9hAAAAKElEQVR42mNk+M9Qz0AEYBxVSF+FjP8ZGP4z/GdgYGBgZGJgYMAJGAgAAK4FCv9pH8yKAAAAAElFTkSuQmCC" },
  png: { src: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAYAAAAf8/9hAAAAN0lEQVR42mNgoAU4/+D/f2yYIs1EGUJIM15DiNWM1RBSNWMYMmoAFQygOBqpkpCokpSpkplIBQDWUj2L1JuvKQAAAABJRU5ErkJggg==" },
  svg: { src: "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16'%3E%3Crect width='16' height='16' fill='rgb(0,128,0)'/%3E%3C/svg%3E" },
  srcset: { srcset: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAYAAAAf8/9hAAAAN0lEQVR42mNgoAU4/+D/f2yYIs1EGUJIM15DiNWM1RBSNWMYMmoAFQygOBqpkpCokpSpkplIBQDWUj2L1JuvKQAAAABJRU5ErkJggg== 1x, data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='32' height='32'%3E%3Crect width='32' height='32' fill='rgb(0,0,200)'/%3E%3C/svg%3E 2x" },
};
let id = 10;
const kids = Object.entries(imgs).map(([k, a]) => [id++, "img", { id: k, width: "16", height: "16", ...a }, []]);
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, kids]]]]];
const html = Object.entries(imgs).map(([k, a]) => `<img id="${k}" width="16" height="16" ${Object.entries(a).map(([n, v]) => `${n}="${v.replace(/"/g, "&quot;")}"`).join(" ")}>`).join("");
const { result } = await run({
  file: dcast(makeDoc({ tree })),
  body: `const live=document.createElement("iframe");live.srcdoc=${JSON.stringify("<!doctype html>" + html)};
await new Promise(s=>{live.onload=s;document.body.appendChild(live);});
const px=async i=>{try{await i.decode()}catch(e){};const c=document.createElement("canvas");c.width=c.height=16;const x=c.getContext("2d");
 try{x.drawImage(i,0,0,16,16)}catch(e){return "draw error"};const p=x.getImageData(8,8,1,1).data;return i.naturalWidth+"x"+i.naturalHeight+" "+Array.from(p).join(",");};
r.live={};r.replay={};for(const k of ${JSON.stringify(Object.keys(imgs))}){r.live[k]=await px(live.contentDocument.getElementById(k));r.replay[k]=await px(d.getElementById(k));}`,
});
console.log("  live:", JSON.stringify(result.live));
expect("data-image", result.replay || {}, result.live || { missing: true });
