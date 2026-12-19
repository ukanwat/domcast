import { build } from "esbuild";
import { execFileSync } from "node:child_process";
import { mkdirSync, rmSync, statSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const root = dirname(fileURLToPath(import.meta.url));
const distDir = join(root, "dist");

rmSync(distDir, { recursive: true, force: true });
mkdirSync(distDir, { recursive: true });

const shared = {
  bundle: true,
  sourcemap: false,
  target: "es2022",
  logLevel: "info",
};

await Promise.all([
  // 1. ESM library build
  build({
    ...shared,
    entryPoints: [join(root, "src/index.ts")],
    outfile: join(distDir, "index.js"),
    format: "esm",
    platform: "neutral",
    minify: false,
  }),
  // 2. CJS library build
  build({
    ...shared,
    entryPoints: [join(root, "src/index.ts")],
    outfile: join(distDir, "index.cjs"),
    format: "cjs",
    platform: "neutral",
    minify: false,
  }),
  // 3. Self-contained browser IIFE bundle (exposing window.__domcastCapture)
  build({
    ...shared,
    entryPoints: [join(root, "src/iife.ts")],
    outfile: join(distDir, "capture-hook.iife.js"),
    format: "iife",
    platform: "browser",
    globalName: "__domcastCapture",
    minify: true,
    legalComments: "none",
    footer: {
      js: "if(typeof window!=='undefined'){window.__domcastCapture=__domcastCapture;}",
    },
  }),
]);

// 4. Emit TypeScript declarations (.d.ts)
execFileSync(
  join(root, "node_modules/.bin/tsc"),
  ["--project", join(root, "tsconfig.json")],
  { stdio: "inherit" }
);

const iifeBytes = statSync(join(distDir, "capture-hook.iife.js")).size;
console.log(
  `Built @domcast/capture (capture-hook.iife.js: ${iifeBytes} bytes / ${(iifeBytes / 1024).toFixed(2)} KB)`
);
