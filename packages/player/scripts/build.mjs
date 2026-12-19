import { execFileSync } from "node:child_process";
import { copyFileSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { gzipSync } from "node:zlib";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(__dirname, "..");
const distDir = path.join(root, "dist");
const MAX_GZIP_BYTES = 15 * 1024; // 15,360 bytes strict gate

rmSync(distDir, { recursive: true, force: true });

// Private members keep their full names through minification (TypeScript `private` is invisible
// to esbuild), which costs ~500 B gzip. Rename them: `_`-prefixed element fields and the
// renderer/element private members below. A name is only listed if every property access to it
// in src/ is `this.<name>` (checked below), so no DOM, public-API or recorded-data property
// (e.g. `muted`, `load`, `viewport`, `colorScheme`, `copyMode`, `assetUrls`) can be renamed.
const PRIVATE = (
  "touched nowMs frozen applyAdoptedSheets applyCss applyDoctype applyEvent applyInputState applyKeyframe " +
  "applyMut applyPtr applyState applySelection applyTopLayer audioEntries audioInitialized " +
  "baseStyleEl buildNode chain createSheetStyleEl " +
  "currentEventIdx currentKfIdx currentMs cursorState dcast docUrl ensureSafeHead frameDocs initAudio " +
  "injectedCss injectedSeq injectedStyleEls jumpMatch kfIndices mountInjectedStyle nodeMap nodeToId " +
  "onClick populateHtmlNode registerNode renderFrameIntoDocument resetEpochState " +
  "resolveUrl rootGutter runSearch scrubAnimations setActive setState setViewport sheetCssText " +
  "scrollState sizeState sheetMap stateEls syncAttributes syncAudio teardown toggleSearch topLayerIds unregisterSubtree " +
  "updateBaseStyle syncTracks detachExisting vpChanged emitEvent linkClicked"
).split(" ");
// Renderer methods only player.ts calls (DcastRenderer is not exported, and none of these names is
// part of the public API or the format): `this.` or `renderer.` accesses only.
const RENDERER = "getDoc getViewport getCursor getCurrentMs syncPlaybackState".split(" ");
{
  const srcDir = path.join(root, "src");
  const bad = [];
  for (const f of readdirSync(srcDir)) {
    // Strip comments and string literals: only code property accesses matter.
    const code = readFileSync(path.join(srcDir, f), "utf8")
      .replace(/\/\*[\s\S]*?\*\/|\/\/.*$/gm, "")
      .replace(/"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`/g, '""');
    for (const n of [...PRIVATE, ...RENDERER, "_\\w+"]) {
      for (const m of code.matchAll(new RegExp(`([\\w$\\])?]+)\\s*\\??\\.\\s*(${n})\\b`, "g"))) {
        if (m[1] !== "this" && !(m[1] === "renderer" && RENDERER.includes(n))) bad.push(`${f}: ${m[0]}`);
      }
    }
  }
  if (bad.length) {
    console.error(`ERROR: mangled private names used outside \`this.\`:\n  ${bad.join("\n  ")}`);
    process.exit(1);
  }
}

const common = {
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
    define: { "import.meta.url": "document.currentScript.src" },
  }),
  // Lazily loaded by the player only for recordings with pixel tiles or packed media.
  build({
    ...common,
    entryPoints: [path.join(root, "src/media.ts")],
    outfile: path.join(distDir, "media.min.js"),
    format: "iife",
  }),
]);

// Emit TypeScript declarations
const tscBin = path.join(root, "node_modules/.bin/tsc");
execFileSync(tscBin, ["-p", path.join(root, "tsconfig.json")], {
  stdio: "inherit",
});

const targets = ["index.js", "element.js", "player.min.js", "extras.js", "media.min.js", "studio.min.js"];
let failed = false;

console.log("\n@domcast/player bundle sizes (gate: <= 15,360 B gzipped):");
for (const file of targets) {
  const buf = readFileSync(path.join(distDir, file));
  const gz = gzipSync(buf, { level: 9 });
  const ok = gz.byteLength <= MAX_GZIP_BYTES;
  if (!ok) failed = true;
  console.log(
    `  ${file.padEnd(16)} raw: ${String(buf.byteLength).padStart(6)} B | gzip: ${String(gz.byteLength).padStart(6)} B (${(gz.byteLength / 1024).toFixed(2)} KB) ${ok ? "PASS" : "FAIL"}`,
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
