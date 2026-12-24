import { execFileSync } from "node:child_process";
import { mkdirSync, rmSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { addDtsExtensions } from "../../../tools/dts-extensions.mjs";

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
  platform: "browser",
  jsx: "automatic",
  external: ["react", "react/jsx-runtime", "remotion", "@domcast/player"],
};

await Promise.all([
  build({
    ...common,
    outfile: path.join(distDir, "index.js"),
    format: "esm",
  }),
  build({
    ...common,
    outfile: path.join(distDir, "index.cjs"),
    format: "cjs",
  }),
]);

execFileSync(
  path.join(root, "node_modules/.bin/tsc"),
  ["-p", path.join(root, "tsconfig.json")],
  { stdio: "inherit" },
);
addDtsExtensions(distDir);

const esmBytes = statSync(path.join(distDir, "index.js")).size;
const cjsBytes = statSync(path.join(distDir, "index.cjs")).size;
console.log(
  `Built @domcast/remotion (index.js: ${esmBytes} B, index.cjs: ${cjsBytes} B)`,
);
