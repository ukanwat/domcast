// A file's first frame is gated like a live one: the engine takes a new document's keyframe at
// the remote browser's first paint, before its webfonts (and late stylesheets) have loaded, so
// the player must hold the first frame until its render-blocking closure (the stylesheet, held
// as an asset, and the font it uses) is in. Watches every animation frame from before the
// player is created: the replica is never visible unstyled or in a fallback font.
// Run: pnpm build && node tests/chrome/file-first-frame.mjs  (CHROME=path, FONT=a .ttf, CHROME_NO_SANDBOX=1 inside sandboxes)
import crypto from "node:crypto";
import fs from "node:fs";
import { dcast, expect, makeDoc, run } from "./harness.mjs";

const fontPath = [process.env.FONT, "/System/Library/Fonts/Supplemental/Andale Mono.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf"].find((p) => p && fs.existsSync(p));
if (!fontPath) {
  console.log("skipped: no .ttf font found (set FONT)");
  process.exit(0);
}
const hash = (b) => crypto.createHash("sha256").update(b).digest("hex").slice(0, 16);
const font = fs.readFileSync(fontPath);
const fh = hash(font);
const css = Buffer.from(`@font-face{font-family:Probe;src:url(dcast://a/${fh}) format("truetype")}#t{font:400 40px Probe,serif;white-space:nowrap;display:inline-block;color:rgb(0,128,0)}`);
const ch = hash(css);
const style = [4, "style", {}, [[5, "#t", `dcast://a/${ch}`]]];
const span = [7, "span", { id: "t" }, [[8, "#t", "Reject all, Accept all"]]];
const doc = makeDoc({ tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [style]], [6, "body", {}, [span]]]]]] });
const file = dcast(doc, { [fh]: { bytes: font, mime: "font/ttf" }, [ch]: { bytes: css, mime: "text/css" } });

// The watcher starts before the player exists: an rAF loop over every frame.
const watch = `(() => { const seen = []; window.__seen = seen; const tick = () => { const f = document.querySelector("#m iframe"); const d = f && f.contentDocument; const t = d && d.getElementById("t");
  if (t && f.style.visibility !== "hidden" && !seen.length) seen.push({ width: t.getBoundingClientRect().width, color: d.defaultView.getComputedStyle(t).color, probe: [...d.fonts].some((x) => x.family.replace(/"/g, "") === "Probe" && x.status === "loaded") });
  requestAnimationFrame(tick); }; requestAnimationFrame(tick); })();`;
const { result } = await run({
  file,
  pre: watch,
  body: `
    for (let i = 0; i < 100 && !window.__seen.length; i++) await new Promise((r) => setTimeout(r, 20));
    await new Promise((r) => setTimeout(r, 300));
    const t = d.getElementById("t");
    r.first = window.__seen[0] || null;
    r.finalWidth = t.getBoundingClientRect().width;`,
});
const first = result.first || {};
expect("file-first-frame", {
  shown: !!result.first,
  styled: first.color,
  fontLoadedAtFirstPaint: first.probe,
  finalWidthAtFirstPaint: Math.abs((first.width ?? -1) - result.finalWidth) <= 1,
}, { shown: true, styled: "rgb(0, 128, 0)", fontLoadedAtFirstPaint: true, finalWidthAtFirstPaint: true });
