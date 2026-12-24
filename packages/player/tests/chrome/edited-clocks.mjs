// What a timeline edit leaves (SCHEMA.md §2.1): clocks stated again at a join, and records that
// are for a stretch of the timeline only. Playback and a seek agree.
// - #tr runs a 1000 ms opacity transition cut from 300 to 700 ms: one record ends at the join
//   (t=300), one starts there as if it had begun at -400: 0.2 at t=200, 0.8 at t=400;
// - #an runs `fade` over 1000 ms, at 0.5x until the join and 2x from there (restated);
// - after a second document (concat) an element with the same id has the same animation, not
//   recorded: it is timed from its document, never by the first document's record;
// - a video sped up past what browsers play (r 6 at 4x) still plays, and never throws;
// - an audio track's stretch, rate and offset; past its end it stays silent.
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const css =
  "@keyframes fade{from{opacity:0}to{opacity:1}}#an{animation:fade 1000ms linear both}div{width:50px;height:50px;background:#000}";
const tree = [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[5, "style", {}, [[6, "#t", css]]]]], [4, "body", {}, [
  [10, "div", { id: "tr" }, []],
  [11, "div", { id: "an" }, []],
  [12, "audio", { id: "au", src: "dcast://a/aa" }, []],
]]]]]];
// 4 s of silence (WAV): no sound on the machine that runs the test.
const wav = Buffer.alloc(44 + 32000, 128);
wav.write("RIFF", 0, "latin1"); wav.writeUInt32LE(36 + 32000, 4); wav.write("WAVEfmt ", 8, "latin1"); wav.writeUInt32LE(16, 16);
wav.writeUInt16LE(1, 20); wav.writeUInt16LE(1, 22); wav.writeUInt32LE(8000, 24); wav.writeUInt32LE(8000, 28); wav.writeUInt16LE(1, 32); wav.writeUInt16LE(8, 34);
wav.write("data", 36, "latin1"); wav.writeUInt32LE(32000, 40);

const tr = { id: 10, p: "opacity", d: 1000, from: "0", to: "1" };
const doc = makeDoc({ tree, anims: [[11, "fade", 0, 0.5]] }, [
  [0, "mut", { epoch: 0, tr: [{ ...tr, t: 0, span: [0, 300] }] }],
  [0, "media", { epoch: 0, id: 12, k: "play", ct: 0, p: false, r: 6 }],
  [300, "mut", { epoch: 0, tr: [{ ...tr, t: -400, span: [300, 600] }], anim: [[11, "fade", [225, 2]]] }],
  [2000, "kf", { epoch: 1, frame: { url: "https://e.test/2", title: "T", vp: { w: 800, h: 500, dpr: 1 }, scroll: [0, 0], sheets: [], tree } }],
], 3000);
doc.audio = [{ id: "n", asset: "aa", startMs: 100, offsetMs: 500, durMs: 400, rate: 2, kind: "narration" }];
const { result } = await run({
  file: dcast(doc, { aa: { bytes: wav, mime: "audio/wav" } }),
  pre: `window.made=[];const A=window.Audio;window.Audio=function(u){const a=new A(u);window.made.push(a);return a;};`,
  body: `const o=(i)=>Math.round(parseFloat(w.getComputedStyle(d.getElementById(i)).opacity)*100)/100;
const both=async(t,g)=>{await p.seek(0);await p.playUntil(t);const x=g();await p.seek(3000);await p.seek(t);return [x,g()];};
const loaded=async()=>{const a=made[0];if(a.readyState<1)await new Promise((k)=>a.addEventListener("loadedmetadata",k,{once:true}));return a;};
r.tr=[await both(200,()=>o("tr")),await both(400,()=>o("tr")),await both(700,()=>o("tr"))];
r.an=[await both(200,()=>o("an")),await both(400,()=>o("an"))];
r.second=await both(2300,()=>o("an"));
p.setRate(4);await p.seek(0);await p.playUntil(500);p.setRate(1);r.rate="played";
await p.seek(300);const a=await loaded();await p.seek(300);r.audio=[a.currentTime,a.playbackRate];
await p.seek(450);await p.playUntil(700);r.after=a.paused;`,
});
expect("edited-clocks", result, {
  tr: [[0.2, 0.2], [0.8, 0.8], [1, 1]],
  an: [[0.1, 0.1], [0.35, 0.35]],
  second: [0.3, 0.3],
  rate: "played",
  audio: [0.9, 2],
  after: true,
});
