// REVIEW-V1 M4: hover is state and survives what doesn't change it. hoverkf.dcast: hover [header] at
// 500 ms, then a periodic keyframe at 1000 ms that doesn't re-state it (a file from before the
// engine did) and the pointer still. hoverclass.dcast: hover [header] at 500 ms, then a recorded
// `class` write on the header at 700 ms. Both play and seek must still show the hover, and a
// recorded `data-dc-s` (the replay's own state attribute) is never taken from the recording.
import fs from "node:fs";
import path from "node:path";
import { expect, run } from "./harness.mjs";

const here = path.dirname(new URL(import.meta.url).pathname);
const H = `const H=()=>[...f.contentDocument.querySelectorAll('[data-dc-s~=hover]')].map(e=>e.localName);`;
const kf = await run({
  file: fs.readFileSync(path.join(here, "../fixtures/hoverkf.dcast")),
  body: `${H}await p.seek(700);r.at700=H();await p.seek(1200);r.seek1200=H();await p.seek(0);await p.playUntil(1200);r.play1200=H();
await p.seek(1600);r.seek1600=H();`,
});
expect("hover-state keyframe", kf.result, { at700: ["header"], seek1200: ["header"], play1200: ["header"], seek1600: ["header"] });
const cls = await run({
  file: fs.readFileSync(path.join(here, "../fixtures/hoverclass.dcast")),
  body: `${H}await p.seek(700);r.at700=H();await p.seek(800);r.seek800=H();r.cls=f.contentDocument.querySelector("header").className;
await p.seek(0);await p.playUntil(800);r.play800=H();`,
});
expect("hover-state class write", cls.result, { at700: ["header"], seek800: ["header"], play800: ["header"], cls: "menu open" });
