// A recorded navigation keeps the old page on screen until the new one can paint (paint
// holding), as a browser does: the new document is built out of sight and replaces the old one
// when its gate opens (its stylesheets and fonts are in). Watches every animation frame while
// playback and seeks cross from document A to document B (whose webfonts load at the gate): the
// stage never shows no page (the black flash), and B is never shown before its font loaded.
// Run: pnpm build && node tests/chrome/doc-swap.mjs  (CHROME=path, FONT=a .ttf, CHROME_NO_SANDBOX=1 inside sandboxes)
import crypto from "node:crypto";
import fs from "node:fs";
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const fonts = [process.env.FONT, "/System/Library/Fonts/Supplemental/Arial Unicode.ttf", "/System/Library/Fonts/Supplemental/Andale Mono.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf"].filter((p) => p && fs.existsSync(p));
if (!fonts.length) {
  console.log("skipped: no .ttf font found (set FONT)");
  process.exit(0);
}
const hash = (b) => crypto.createHash("sha256").update(b).digest("hex").slice(0, 16);
const font = fs.readFileSync(fonts[0]);
const fh = hash(font);
const assets = { [fh]: { bytes: font, mime: "font/ttf" } };
const page = (epoch, id, text, color) => {
  const css = Buffer.from(`@font-face{font-family:Probe${epoch};src:url(dcast://a/${fh}) format("truetype")}#${id}{font:400 40px Probe${epoch},serif;color:${color}}`);
  const ch = hash(css);
  assets[ch] = { bytes: css, mime: "text/css" };
  return { url: `https://e.test/${id}`, title: id, vp: { w: 800, h: 500, dpr: 1 }, scroll: [0, 0], sheets: [], tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[4, "style", {}, [[5, "#t", `dcast://a/${ch}`]]]]], [6, "body", {}, [[7, "p", { id }, [[8, "#t", text]]]]]]]]] };
};
const a = page(0, "a", "Old page", "rgb(0, 0, 200)");
const b = page(1, "b", "New page", "rgb(0, 128, 0)");
const doc = makeDoc(a, [[1000, "kf", { epoch: 1, frame: b }]], 2000);
doc.events[0][2].frame = a;
const file = dcast(doc, assets);

// What the stage shows now: the visible replica iframe's page ("none": no page, the black
// flash; "-unfont": in a fallback font).
const state = `window.__state = () => {
  const vis = [...document.querySelectorAll("#m iframe")].filter((f) => getComputedStyle(f).visibility !== "hidden");
  const d = vis.length === 1 ? vis[0].contentDocument : null;
  const p = d && (d.getElementById("a") || d.getElementById("b"));
  const fam = p && d.defaultView.getComputedStyle(p).fontFamily.split(",")[0];
  return !p ? "none" : p.id + ([...d.fonts].some((x) => x.family.replace(/"/g, "") === fam && x.status === "loaded") ? "" : "-unfont");
};
window.__seen = []; const tick = () => { window.__seen.push(__state()); requestAnimationFrame(tick); }; requestAnimationFrame(tick);`;
const { result } = await run({
  file,
  pre: state,
  body: `
    const frames = () => [...new Set(window.__seen.splice(0))];
    await p.seek(500);
    await new Promise((r) => setTimeout(r, 100));
    frames();
    // Playback crosses into B: what each played frame shows, at once and on every animation frame.
    const atFrame = [];
    const off = p.onFrame(() => atFrame.push(__state()));
    await p.playUntil(1500);
    await new Promise((r) => setTimeout(r, 300));
    off();
    r.play = [...new Set([...atFrame, ...frames()])];
    // Seeks: back to A (a rebuild), then forward to B; what shows right as the seek applies.
    p.seek(500);
    r.seekBackAtOnce = __state();
    await new Promise((r) => setTimeout(r, 300));
    r.seekBack = frames();
    p.seek(1500);
    r.seekFwdAtOnce = __state();
    await new Promise((r) => setTimeout(r, 300));
    r.seekFwd = frames();
    r.iframes = document.querySelectorAll("#m iframe").length;
    r.text = document.querySelector("#m iframe").contentDocument.body.textContent;`,
});
// Every frame shows a whole page, A or B: never none, never B in a fallback font.
const whole = (xs) => (xs || ["?"]).every((x) => x === "a" || x === "b");
expect("doc-swap", { ...result, play: whole(result.play) && result.play.at(-1), seekBack: whole(result.seekBack) && result.seekBack.at(-1), seekFwd: whole(result.seekFwd) && result.seekFwd.at(-1) }, {
  play: "b",
  seekBackAtOnce: "b",
  seekBack: "a",
  seekFwdAtOnce: "a",
  seekFwd: "b",
  iframes: 1,
  text: "New page",
});
