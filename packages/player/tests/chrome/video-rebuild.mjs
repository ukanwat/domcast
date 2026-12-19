// A seek that rebuilds the document while a video's frame is still on its way to its image: that
// image never loads (its document is gone), and the frame waited for it forever, so did every
// later seek (`verify --browser` never finished on long takes with a <video>).
import fs from "node:fs";
import path from "node:path";
import { expect, run } from "./harness.mjs";

const here = path.dirname(new URL(import.meta.url).pathname);
const { result } = await run({
  file: fs.readFileSync(path.join(here, "../fixtures/video.dcast")),
  size: [1280, 800],
  body: `const sleep=(ms)=>new Promise((f)=>setTimeout(f,ms));
const done=(pr)=>Promise.race([pr.then(()=>true),sleep(5000).then(()=>false)]);r.stuck=0;
for(let i=0;i<60&&!r.stuck;i++){p.play();await sleep(20+(i*7)%60);p.pause();if(!(await done(p.seek(i%2?300:900))))r.stuck=i+1;}`,
});
expect("video-rebuild", result, { stuck: 0 });
