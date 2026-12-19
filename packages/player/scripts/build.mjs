import { execFileSync } from "node:child_process";
import { readFileSync, rmSync } from "node:fs";
import { gzipSync } from "node:zlib";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(__dirname, "..");
const distDir = path.join(root, "dist");
const MAX_GZIP_BYTES = 15 * 1024; // 15,360 bytes strict gate

rmSync(distDir, { recursive: true, force: true });

const common = {
  bundle: true,
  minify: true,
  target: ["es2022"],
  legalComments: "none",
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
    entryPoints: [path.join(root, "src/standalone.ts")],
    outfile: path.join(distDir, "player.min.js"),
    format: "iife",
    globalName: "__domcast__",
  }),
]);

// Emit TypeScript declarations
const tscBin = path.join(root, "node_modules/.bin/tsc");
execFileSync(tscBin, ["-p", path.join(root, "tsconfig.json")], {
  stdio: "inherit",
});

const targets = ["index.js", "element.js", "player.min.js", "studio.min.js"];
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
