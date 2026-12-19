// State most files don't have (rare-state.ts: the top layer, content-visibility boxes) and audio
// tracks are in media.min.js for the file player. A file with only that state (no pixels, no media)
// still loads the module at mount, before its first frame, and replays it; a file without it
// loads nothing. PNG_DIR=dir also writes a screenshot of each.
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const page = (body) => [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", { style: "margin:0" }, body]]]]];
const png = (n) => (process.env.PNG_DIR ? `${process.env.PNG_DIR}/rare-state-${n}.png` : undefined);
// Every `new Audio()` the page makes, so a test can see the track elements.
const pre = `window.__audios=[];const A=window.Audio;window.Audio=function(u){const a=new A(u);__audios.push(a);return a};`;
const loaded = `r.media=!!window.domcastMedia;`;

// A modal dialog only.
const modal = makeDoc({
  sheets: [{ id: 1, css: "dialog{width:200px;height:100px;border:0;padding:0}dialog::backdrop{background:rgb(255,0,0)}" }],
  topLayer: [{ id: 14, kind: "dialog-modal" }],
  tree: page([[10, "p", {}, [[11, "#t", "page"]]], [14, "dialog", { id: "dlg", open: "" }, [[15, "#t", "modal"]]]]),
});
const m = await run({
  file: dcast(modal),
  png: png("modal"),
  body: `${loaded}await p.seek(0);const g=d.getElementById("dlg");r.modal=g.matches(":modal");r.backdrop=w.getComputedStyle(g,"::backdrop").backgroundColor;`,
});
expect("modal-only file", m.result, { media: true, modal: true, backdrop: "rgb(255, 0, 0)" });

// A content-visibility: auto box only, scrolled past (it never rendered in the replay).
const cv = makeDoc({
  scroll: [0, 500],
  scrollbar: 0,
  sizes: [[11, 800, 600]],
  tree: page([
    [11, "div", { id: "cv", style: "content-visibility:auto;contain-intrinsic-height:auto 100px;padding:10px;border:5px solid" }, [[12, "div", { style: "height:570px" }, []]]],
    [13, "div", { id: "after", style: "height:2000px;background:rgb(0,0,255)" }, [[14, "#t", "below"]]],
  ]),
});
const c = await run({
  file: dcast(cv),
  png: png("cv"),
  body: `${loaded}await p.seek(0);r.after=Math.round(d.getElementById("after").getBoundingClientRect().top);r.y=w.scrollY;`,
});
expect("content-visibility-only file", c.result, { media: true, after: 100, y: 500 });

// An audio track only (silent WAV; Chrome is muted).
const wav = Buffer.alloc(44 + 8000);
wav.write("RIFF", 0);
wav.writeUInt32LE(36 + 8000, 4);
wav.write("WAVEfmt ", 8);
wav.writeUInt32LE(16, 16);
wav.writeUInt16LE(1, 20);
wav.writeUInt16LE(1, 22);
wav.writeUInt32LE(8000, 24);
wav.writeUInt32LE(8000, 28);
wav.writeUInt16LE(1, 32);
wav.writeUInt16LE(8, 34);
wav.write("data", 36);
wav.writeUInt32LE(8000, 40);
wav.fill(128, 44);
const hash = "a".repeat(64);
const audio = { ...makeDoc({ tree: page([[10, "p", {}, [[11, "#t", "talk"]]]]) }), audio: [{ id: "t1", asset: hash, startMs: 200, offsetMs: 100, gain: 0.5, kind: "narration" }] };
const a = await run({
  file: dcast(audio, { [hash]: { bytes: wav, mime: "audio/wav" } }),
  pre,
  body: `${loaded}await p.seek(0);const el=__audios[0];r.n=__audios.length;r.blob=!!el&&el.src.startsWith("blob:");r.volume=el&&el.volume;
r.before=el&&el.currentTime;await p.seek(700);r.at700=el&&Math.round(el.currentTime*10)/10;p.destroy();r.destroyed=el&&!el.hasAttribute("src");`,
});
expect("audio-track-only file", a.result, { media: true, n: 1, blob: true, volume: 0.5, before: 0.1, at700: 0.6, destroyed: true });

// None of that: nothing loads.
const plain = await run({ file: dcast(makeDoc({ tree: page([[10, "p", {}, [[11, "#t", "plain"]]]]) })), pre, body: `${loaded}await p.seek(0);r.audios=__audios.length;` });
expect("plain file", plain.result, { media: false, audios: 0 });
