// REVIEW-V1 M5: `await seek()` resolves when the frame is complete, or rejects naming the nodes
// that can't be shown, never on a timer. An image whose bytes don't decode and a pixel tile whose
// VP9 frame doesn't decode both fail the seek with their ids; a good frame resolves.
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const junk = { bytes: Buffer.from("not an image, not a video frame".repeat(4)), mime: "image/png" };
const tree = (kids) => [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, kids]]]]];
const body = `const t0=performance.now();try{await p.seek(500);r.ok=true}catch(e){r.nodes=e.nodes}r.fast=performance.now()-t0<4000;`;

const img = await run({ file: dcast(makeDoc({ tree: tree([[12, "img", { id: "i", src: "dcast://a/bad", style: "width:50px;height:50px" }, []]]) }), { bad: junk }), body });
expect("seek-fail image", img.result, { nodes: [12], fast: true });

const tile = await run({
  file: dcast(
    makeDoc({ tree: tree([[10, "canvas", { id: "c", width: "64", height: "64" }, []]]), opaque: [10] }, [
      [100, "tile", { epoch: 0, id: 10, w: 64, h: 64, box: [64, 64], a: "bad", key: true, codec: "vp09.00.10.08.01.06.06.06.00" }],
    ]),
    { bad: { ...junk, mime: "video/x-dcast-tile" } },
  ),
  body,
});
expect("seek-fail tile", tile.result, { nodes: [10], fast: true });

// A picture or a frame whose bytes are not in the file: the same, never a seek that waits for them.
for (const ev of [["can", { epoch: 0, id: 10, w: 64, h: 64, asset: "gone" }], ["tile", { epoch: 0, id: 10, w: 64, h: 64, box: [64, 64], a: "gone", key: true, codec: "vp09.00.10.08.01.06.06.06.00" }]]) {
  const { result } = await run({ file: dcast(makeDoc({ tree: tree([[10, "canvas", { id: "c", width: "64", height: "64" }, []]]), opaque: [10] }, [[100, ...ev]])), body: body.replace("await p.seek(500)", `await Promise.race([p.seek(500),new Promise((_,n)=>setTimeout(()=>n(Error("stuck")),5000))])`) });
  expect(`seek-fail missing ${ev[0]}`, result, { nodes: [10], fast: true });
}

const good = await run({ file: dcast(makeDoc({ tree: tree([[13, "p", {}, [[14, "#t", "fine"]]]]) })), body });
expect("seek-fail none", good.result, { ok: true, fast: true });
