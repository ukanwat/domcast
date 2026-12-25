import { execFileSync } from "node:child_process";
import { copyFileSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { gzipSync } from "node:zlib";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { addDtsExtensions } from "../../../tools/dts-extensions.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(__dirname, "..");
const distDir = path.join(root, "dist");
// 16,384 B strict gate: the v1 format includes stylesheet assets, `enc`, scrollbars and the first-paint gate.
const MAX_GZIP_BYTES = 16 * 1024;

rmSync(distDir, { recursive: true, force: true });

// Private members keep their full names through minification (TypeScript `private` is invisible
// to esbuild), which costs ~500 B gzip. The renderer's are `#private` (esbuild shortens those);
// the element's are renamed here: `_`-prefixed fields and the private methods below. A name is
// only listed if every property access to it in src/ is `this.<name>` (checked below), so no
// DOM, public-API or recorded-data property can be renamed.
const PRIVATE = "jumpMatch runSearch syncAttributes teardown toggleSearch".split(" ");
// Renderer members and options only player.ts and live.ts use (DcastRenderer is not exported, and
// none of these names is part of the public API, the format, the DOM or media.min.js, a separate
// build): `this.`, `renderer.` or `opts.` accesses only.
const RENDERER = (
  "getDoc getViewport getCursor getCurrentMs syncPlaybackState idOf settle reindex gate gated iframe " +
  "onViewportChange onEmitEvent onLink pointer held frameDocs onScreen viewTo"
).split(" ");
{
  const srcDir = path.join(root, "src");
  const bad = [];
  for (const f of readdirSync(srcDir)) {
    // Strip comments and string literals: only code property accesses matter.
    const code = readFileSync(path.join(srcDir, f), "utf8")
      .replace(/\/\*[\s\S]*?\*\/|\/\/.*$/gm, "")
      .replace(/"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`/g, '""');
    for (const n of [...PRIVATE, ...RENDERER, "_[a-zA-Z]\\w*"]) {
      for (const m of code.matchAll(new RegExp(`([\\w$\\])?]+)\\s*\\??\\.\\s*(${n})\\b`, "g"))) {
        if (m[1] !== "this" && !(["renderer", "opts"].includes(m[1]) && RENDERER.includes(n))) bad.push(`${f}: ${m[0]}`);
      }
    }
  }
  if (bad.length) {
    console.error(`ERROR: mangled private names used outside \`this.\`:\n  ${bad.join("\n  ")}`);
    process.exit(1);
  }
}

// `__LIVE__`: live-only code (asset tracking for bytes still on the way, the viewer's own pointer,
// held scrollers, instant resize) is in the live bundles only; the file player is built without it.
const common = {
  define: { __LIVE__: "false" },
  bundle: true,
  minify: true,
  target: ["es2022"],
  legalComments: "none",
  mangleProps: new RegExp(`^(?:_[a-zA-Z]+|${[...PRIVATE, ...RENDERER].join("|")})$`),
};

await Promise.all([
  build({
    ...common,
    entryPoints: [path.join(root, "src/index.ts")],
    outfile: path.join(distDir, "index.js"),
    format: "esm",
  }),
  build({
    ...common,
    entryPoints: [path.join(root, "src/element.ts")],
    outfile: path.join(distDir, "element.js"),
    format: "esm",
  }),
  // Optional presentation add-on (smoothed pointer, click ripples, auto-zoom); its own bundle,
  // so it never counts against the core player's gate.
  build({
    ...common,
    entryPoints: [path.join(root, "src/studio.ts")],
    outfile: path.join(distDir, "studio.min.js"),
    format: "iife",
    globalName: "DomcastStudio",
  }),
  // Click-through (`<domcast-player steps>`), loaded by the element only when it has the attribute.
  build({
    ...common,
    entryPoints: [path.join(root, "src/steps.ts")],
    outfile: path.join(distDir, "steps.min.js"),
    format: "iife",
  }),
  build({
    ...common,
    entryPoints: [path.join(root, "src/extras.ts")],
    outfile: path.join(distDir, "extras.js"),
    format: "esm",
  }),
  build({
    ...common,
    entryPoints: [path.join(root, "src/standalone.ts")],
    outfile: path.join(distDir, "player.min.js"),
    format: "iife",
    globalName: "__domcast__",
    define: { __LIVE__: "false", "import.meta.url": "document.currentScript.src" },
  }),
  // Lazily loaded by the player only for recordings with pixel tiles or packed media.
  build({
    ...common,
    entryPoints: [path.join(root, "src/media.ts")],
    define: { __LIVE__: "true" },
    outfile: path.join(distDir, "media.min.js"),
    format: "iife",
  }),
  // Live mode (ws:// streams): separate entries, so the core stays small.
  build({
    ...common,
    entryPoints: [path.join(root, "src/live.ts")],
    define: { __LIVE__: "true" },
    outfile: path.join(distDir, "live.js"),
    format: "esm",
  }),
  build({
    ...common,
    entryPoints: [path.join(root, "src/standalone-live.ts")],
    define: { __LIVE__: "true" },
    outfile: path.join(distDir, "player-live.min.js"),
    format: "iife",
    globalName: "__domcast__",
  }),
]);

// Emit TypeScript declarations
const tscBin = path.join(root, "node_modules/.bin/tsc");
execFileSync(tscBin, ["-p", path.join(root, "tsconfig.json")], {
  stdio: "inherit",
});
addDtsExtensions(distDir);

const targets = ["index.js", "element.js", "player.min.js", "extras.js", "media.min.js", "studio.min.js", "steps.min.js"];
let failed = false;

console.log("\n@domcast/player bundle sizes (gate: <= 16,384 B gzipped):");
for (const file of targets) {
  const buf = readFileSync(path.join(distDir, file));
  const gz = gzipSync(buf, { level: 9 });
  const ok = gz.byteLength <= MAX_GZIP_BYTES;
  if (!ok) failed = true;
  console.log(
    `  ${file.padEnd(16)} raw: ${String(buf.byteLength).padStart(6)} B | gzip: ${String(gz.byteLength).padStart(6)} B (${(gz.byteLength / 1024).toFixed(2)} KB) ${ok ? "PASS" : "FAIL"}`,
  );
}

console.log("live mode (separate entries, not gated; each includes the core):");
for (const file of ["live.js", "player-live.min.js"]) {
  const buf = readFileSync(path.join(distDir, file));
  const gz = gzipSync(buf, { level: 9 });
  console.log(
    `  ${file.padEnd(19)} raw: ${String(buf.byteLength).padStart(6)} B | gzip: ${String(gz.byteLength).padStart(6)} B (${(gz.byteLength / 1024).toFixed(2)} KB)`,
  );
}

if (failed) {
  console.error(`\nERROR: Bundle exceeded ${MAX_GZIP_BYTES} byte gzipped limit.`);
  process.exit(1);
}

// The Rust crates embed the player with include_str!. Their copies are this build's output,
// never edited or merged by hand.
for (const crate of ["domcast-cli", "domcast-viewer"]) {
  for (const file of ["player.min.js", "media.min.js"]) {
    copyFileSync(path.join(distDir, file), path.resolve(root, "../../crates", crate, "assets", file));
  }
}
for (const file of ["player-live.min.js", "steps.min.js"]) {
  copyFileSync(path.join(distDir, file), path.resolve(root, "../../crates/domcast-cli/assets", file));
}
