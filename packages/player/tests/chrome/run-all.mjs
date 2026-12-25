// Runs every real-Chrome test, one after another, and reports all failures at the end (a failing
// test no longer stops the ones after it). Exit code 1 if any failed.
// usage: node tests/chrome/run-all.mjs [name...]   (names without .mjs: only those)
import { spawnSync } from "node:child_process";
import path from "node:path";

const here = path.dirname(new URL(import.meta.url).pathname);
const all = ["cssom-realm", "doc-mode", "top-layer", "rare-state", "links", "seek-paint", "file-first-frame", "seek-fail", "canvas-box", "pseudo-state", "hover-state", "frames", "gzip-bomb", "color-scheme", "data-image", "element", "layout-state", "play-seek", "play-complete", "steps", "quiet-page", "element-size", "react-steps", "landing-lag", "video-rebuild", "engines", "animations", "edited-clocks", "video", "image-seek", "focus", "scrollbars", "live-fonts", "doc-swap", "live-first-paint", "live-font-subset", "live-frame-fonts", "live-media", "live-typing", "live-input", "platform-fonts", "live-press", "live-hover-frame", "live-hover-transition"];
const only = process.argv.slice(2);
const failed = [];
for (const name of only.length ? only : all) {
  const t0 = Date.now();
  const r = spawnSync(process.execPath, [path.join(here, `${name}.mjs`)], { stdio: "inherit" });
  const s = ((Date.now() - t0) / 1000).toFixed(1);
  if (r.status !== 0) failed.push(`${name} (${r.signal ?? `exit ${r.status}`}, ${s} s)`);
  console.log(`-- ${r.status === 0 ? "ok" : "FAILED"} ${name} (${s} s)`);
}
console.log(failed.length ? `\n${failed.length} failed:\n  ${failed.join("\n  ")}` : "\nall passed");
process.exit(failed.length ? 1 : 0);
