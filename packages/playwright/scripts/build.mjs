import { execFileSync } from "node:child_process";
import { mkdirSync, rmSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(__dirname, "..");
const distDir = path.join(root, "dist");

rmSync(distDir, { recursive: true, force: true });
mkdirSync(distDir, { recursive: true });

const common = {
  entryPoints: [path.join(root, "src/index.ts")],
  bundle: true,
  minify: false,
  sourcemap: false,
  target: ["es2022"],
  platform: "node",
  external: ["@domcast/capture", "playwright", "playwright-core"],
};

await Promise.all([
  build({
    ...common,
    outfile: path.join(distDir, "index.js"),
    format: "esm",
    define: { __DOMCAST_MODULE_URL__: "undefined" },
  }),
  build({
    ...common,
    outfile: path.join(distDir, "index.cjs"),
    format: "cjs",
    define: { __DOMCAST_MODULE_URL__: '""' },
  }),
]);

execFileSync(
  path.join(root, "node_modules/.bin/tsc"),
  ["-p", path.join(root, "tsconfig.json")],
  { stdio: "inherit" },
);

const esmBytes = statSync(path.join(distDir, "index.js")).size;
const cjsBytes = statSync(path.join(distDir, "index.cjs")).size;
console.log(
  `Built @domcast/playwright (index.js: ${esmBytes} B, index.cjs: ${cjsBytes} B)`,
);
