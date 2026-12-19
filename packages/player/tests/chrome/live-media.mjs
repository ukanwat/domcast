// Live pictures and sound, real codecs (a page that encodes VP9 tiles and Opus itself):
//   1. While the next document is built out of sight (its stylesheet is on the way), the one on
//      screen keeps getting its own frames, whether the next is another page or the same page's
//      state built again; then the new one has its own, from its first frame on screen.
//   2. Sound plays at its capture time after a run that never came: Chrome's AudioDecoder numbers
//      its outputs on from the first by duration, whatever the packets say.
//   3. Leaving a page while its frames are being decoded logs no error.
//   4. When the player gives back spare playout delay, the sound skips ahead cleanly: the level of
//      what is played (Web Audio's own output, recorded) never doubles nor drops out.
// Run: pnpm build && node tests/chrome/live-media.mjs  (see live-stub.mjs)
import { check, runLive } from "./live-stub.mjs";

const lib = `
const hash = (n) => n.toString(16).padStart(16, "0");
let assets = 1;
const CANVAS = [7, "canvas", { style: "display:block;width:64px;height:64px" }];
/** VP9 frames of solid colours (first a key frame), as tile payloads and bytes. */
const tiles = async (colours) => {
  const out = [];
  const enc = new VideoEncoder({ output: (c) => { const b = new Uint8Array(c.byteLength); c.copyTo(b); out.push({ b, key: c.type === "key" }); }, error: (e) => { throw e; } });
  enc.configure({ codec: "vp09.00.10.08", width: 64, height: 64, bitrate: 1e6, latencyMode: "realtime" });
  const c = new OffscreenCanvas(64, 64), x = c.getContext("2d");
  colours.forEach((f, i) => { x.fillStyle = f; x.fillRect(0, 0, 64, 64); const v = new VideoFrame(c, { timestamp: i * 33000 }); enc.encode(v, { keyFrame: i === 0 }); v.close(); });
  await enc.flush(); enc.close();
  return out;
};
const pushTile = (epoch, f) => { const a = hash(assets++); srv.asset(a, "video/x-dcast-tile", f.b);
  srv.media([[srv.now(), "tile", { epoch, id: 7, w: 64, h: 64, box: [64, 64], a, key: f.key, codec: f.key ? "vp09.00.10.08" : undefined }]]); };
/** The colour the page on screen shows in its canvas: r, g, b, whichever leads ("": nothing). */
const colour = async () => { const el = shown().querySelector("canvas"); const u = /url\\("(blob:[^"]+)"/.exec(el?.style.background || el?.style.backgroundImage || "");
  if (!u) return ""; try { const im = await createImageBitmap(await (await fetch(u[1])).blob()); const x = new OffscreenCanvas(1, 1).getContext("2d"); x.drawImage(im, 32, 32, 1, 1, 0, 0, 1, 1);
  const d = [...x.getImageData(0, 0, 1, 1).data].slice(0, 3); return "rgb"[d.indexOf(Math.max(...d))]; } catch { return "gone"; } };
`;

// 1. The document on screen keeps its picture while the next is held.
for (const same of [false, true]) {
  const { result: r } = await runLive({
    page: `${lib}
    const [R, G, B] = await tiles(["#f00", "#0f0", "#00f"]);
    const [B2] = await tiles(["#00f"]);
    await player(() => srv.kf(0, tree("", CANVAS)));
    pushTile(0, R);
    const r = { first: await until(async () => (await colour()) === "r") };
    // The next document, held: its stylesheet is on the way.
    const old = shown();
    srv.kf(${same ? 0 : 1}, tree("dcast://a/" + hash(0xc55), CANVAS), { url: "https://e.test/next" });
    await until(() => document.querySelectorAll("#stage iframe").length === 2);
    pushTile(0, G);
    r.during = await until(async () => shown() === old && (await colour()) === "g", 1500);
    ${same ? "pushTile(0, B);" : "pushTile(1, B2);"}
    ${same ? `r.again = await until(async () => shown() === old && (await colour()) === "b", 1500);` : `await sleep(300); r.again = shown() === old && (await colour()) === "g";`}
    // Its stylesheet lands: it is shown with its own picture on the very first frame.
    let first = null;
    const tick = () => { if (shown() !== old) first ??= shown().querySelector("canvas").style.background.includes("blob:"); else requestAnimationFrame(tick); };
    requestAnimationFrame(tick);
    srv.asset(hash(0xc55), "text/css", new TextEncoder().encode("body{margin:0}"));
    r.after = await until(async () => shown() !== old && (await colour()) === "b");
    await until(() => first !== null);
    r.firstFrame = first;
    const R2 = (await tiles(["#f00"]))[0];
    pushTile(${same ? 0 : 1}, R2);
    r.next = await until(async () => (await colour()) === "r");
    return r;`,
  });
  check(same ? "the same page built again" : "another page", {
    "the first frame shows": r.first,
    "the page on screen gets its frames while the next is built": r.during && r.again,
    "the next page is shown with its picture": r.after && r.firstFrame,
    "and gets its frames": r.next,
  }, r);
}

// 2. Sound after a lost run: each run is heard at its own time.
{
  const { result: r } = await runLive({
    page: `${lib}
    // 3 s of a rising tone in 20 ms Opus packets, 100 ms a run.
    const packets = [];
    const enc = new AudioEncoder({ output: (c) => { const b = new Uint8Array(c.byteLength); c.copyTo(b); packets.push(b); }, error: (e) => { throw e; } });
    enc.configure({ codec: "opus", sampleRate: 48000, numberOfChannels: 1, bitrate: 64000, opus: { frameDuration: 20000 } });
    for (let i = 0; i < 150; i++) { const data = new Float32Array(960); for (let k = 0; k < 960; k++) data[k] = 0.3 * Math.sin((2 * Math.PI * (300 + i * 10) * (i * 960 + k)) / 48000);
      const d = new AudioData({ format: "f32-planar", sampleRate: 48000, numberOfFrames: 960, numberOfChannels: 1, timestamp: i * 20000, data }); enc.encode(d); d.close(); }
    await enc.flush();
    const runs = [];
    for (let i = 0; i + 5 <= 150; i += 5) { const ps = packets.slice(i, i + 5); const b = new Uint8Array(ps.reduce((n, p) => n + 2 + p.length, 0)); let o = 0;
      for (const p of ps) { b[o] = p.length & 255; b[o + 1] = p.length >> 8; b.set(p, o + 2); o += 2 + p.length; } runs.push(b); }
    // What is played: the times given to Web Audio, and the packets' own (the module's tap).
    const taps = [], starts = [];
    window.__dcMediaTap = (k, t, wall) => k === "a" && taps.push([t, wall]);
    const start = AudioBufferSourceNode.prototype.start;
    AudioBufferSourceNode.prototype.start = function (at) { starts.push(at); return start.call(this, at); };
    const p = await player(() => srv.kf(0, tree("", CANVAS)));
    const t0 = srv.now();
    const lost = [8, 9, 17];
    for (let i = 0; i < runs.length; i++) { await until(() => srv.now() >= t0 + i * 100); const a = hash(assets++);
      if (!lost.includes(i)) srv.asset(a, "audio/x-dcast-opus", runs[i]);
      srv.media([[t0 + i * 100, "aud", { a, codec: "opus", sr: 48000, ch: 1, d: 100, f: 20 }]]); }
    await sleep(600);
    return { taps: taps.map(([t]) => t - t0), starts, stats: p.liveStats().media };`,
  });
  // The packets sent, by time from the first. Each gives one output, in order: the offset of its
  // start from its own time moves only as the player adjusts its delay (under 100 ms here), not by
  // the lost runs' lengths (200, then 300 ms).
  const sent = Array.from({ length: 150 }, (_, i) => i * 20).filter((t) => ![8, 9, 17].includes(Math.floor(t / 100)));
  const off = r.starts.map((s, i) => s * 1000 - sent[sent.length - r.starts.length + i]);
  const base = off[Math.floor(off.length / 4)];
  const drift = Math.max(...off.slice(5).map((o) => Math.abs(o - base)));
  check("sound after lost runs", {
    "every packet that came is played, at its packet's time": r.taps.length >= sent.length - 5 && r.starts.length === r.taps.length && r.taps.every((t) => sent.some((s) => Math.abs(s - t) < 0.5)) && new Set(r.taps.map(Math.round)).size === r.taps.length,
    "the lost runs are silence of their own length": [800, 1700].every((t) => !r.taps.some((x) => x >= t - 0.5 && x < t + (t === 800 ? 199 : 99))) && r.taps.some((x) => Math.abs(x - 1000) < 0.5) && r.taps.some((x) => Math.abs(x - 2980) < 0.5),
    "start times stay on packet times": drift < 150,
  }, { drift, ...r });
}

// 3. Pages left while their frames are being decoded.
{
  const { result: r, errors } = await runLive({
    page: `${lib}
    const f = await tiles(Array.from({ length: 12 }, (_, i) => (i % 2 ? "#f00" : "#0f0")));
    const p = await player(() => srv.kf(0, tree("", CANVAS)));
    for (let e = 0; e < 25; e++) {
      for (const x of f) pushTile(e, x);
      await sleep(e % 5);
      srv.kf(e + 1, tree("", CANVAS));
      await until(() => p.liveStats().lastSeq === e + 2);
      await sleep(30);
    }
    pushTile(25, f[0]);
    const r = { last: await until(async () => (await colour()) === "g"), decoded: p.liveStats().media.decoded };
    // And the player itself closed.
    for (const x of f) pushTile(25, x);
    p.destroy();
    await sleep(200);
    return r;`,
  });
  check("pages left while decoding", { "no error": !errors.length, "the last page shows its picture": r.last }, { r, errors: errors.slice(0, 5) });
}

// 4. A steady tone whose every run has 120 ms to spare: after 2.5 s the delay shrinks by about 80 ms.
{
  const { result: r } = await runLive({
    page: `${lib}
    const packets = [];
    const enc = new AudioEncoder({ output: (c) => { const b = new Uint8Array(c.byteLength); c.copyTo(b); packets.push(b); }, error: (e) => { throw e; } });
    enc.configure({ codec: "opus", sampleRate: 48000, numberOfChannels: 1, bitrate: 96000, opus: { frameDuration: 20000 } });
    for (let i = 0; i < 250; i++) { const data = new Float32Array(960); for (let k = 0; k < 960; k++) data[k] = 0.3 * Math.sin((2 * Math.PI * 440 * (i * 960 + k)) / 48000);
      const d = new AudioData({ format: "f32-planar", sampleRate: 48000, numberOfFrames: 960, numberOfChannels: 1, timestamp: i * 20000, data }); enc.encode(d); d.close(); }
    await enc.flush();
    // What reaches the output, sample by sample.
    const heard = [];
    const connect = AudioNode.prototype.connect;
    AudioNode.prototype.connect = function (to, ...a) {
      if (to instanceof AudioDestinationNode && !this.__rec) {
        this.__rec = true;
        const code = "registerProcessor('rec', class extends AudioWorkletProcessor { process([i]) { this.port.postMessage([currentFrame, i[0] ? i[0].slice() : null]); return true; } })";
        this.context.audioWorklet.addModule(URL.createObjectURL(new Blob([code], { type: "text/javascript" }))).then(() => {
          const n = new AudioWorkletNode(this.context, "rec", { numberOfOutputs: 0 });
          n.port.onmessage = (e) => heard.push(e.data);
          connect.call(this, n);
        });
      }
      return connect.call(this, to, ...a);
    };
    const p = await player(() => srv.kf(0, tree("", CANVAS)));
    const t0 = srv.now();
    const delays = [];
    for (let i = 0; i < 50; i++) { await until(() => srv.now() >= t0 + i * 100); const ps = packets.slice(i * 5, i * 5 + 5);
      const b = new Uint8Array(ps.reduce((n, p) => n + 2 + p.length, 0)); let o = 0; for (const p of ps) { b[o] = p.length & 255; b[o + 1] = p.length >> 8; b.set(p, o + 2); o += 2 + p.length; }
      const a = hash(assets++); srv.asset(a, "audio/x-dcast-opus", b); srv.media([[t0 + i * 100, "aud", { a, codec: "opus", sr: 48000, ch: 1, d: 100, f: 20 }]]);
      delays.push(p.liveStats().media?.delayMs ?? 0); }
    // The level (RMS over the tone's average, 1: as recorded) of every 10 ms from 1 s in to 0.5 s before the end.
    const pcm = new Float32Array(heard.length * 128); heard.forEach(([, b], i) => b && pcm.set(b, i * 128));
    const level = []; for (let i = 0; i + 480 <= pcm.length; i += 480) { let e = 0; for (let k = i; k < i + 480; k++) e += pcm[k] * pcm[k]; level.push(Math.sqrt(e / 480) / (0.3 / Math.SQRT2)); }
    const from = level.findIndex((l) => l > 0.8) + 50; const mid = level.slice(from, -50);
    let jump = 0; for (let i = (from + 1) * 480; i < (level.length - 50) * 480; i++) jump = Math.max(jump, Math.abs(pcm[i] - pcm[i - 1]));
    return { first: Math.max(...delays), last: delays.at(-1), max: Math.max(...mid), min: Math.min(...mid), jump, n: mid.length, stats: p.liveStats().media };`,
  });
  check("the playout delay shrinks", {
    "it does, during the tone": r.first - r.last > 40 && r.n > 300,
    "no sound is played over other sound": r.max < 1.15,
    "none drops out": r.min > 0.4,
    "no click: the wave never jumps (a 440 Hz tone moves 0.017 a sample)": r.jump < 0.06,
  }, r);
}
