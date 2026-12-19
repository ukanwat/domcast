// dist/: index.html, editor.css, editor.js (bundled with @domcast/player and @domcast/core's
// browser build), core_bg.wasm, and the player's media.min.js (pixel tiles + synced media), which
// the player loads next to editor.js only for recordings that need it. Static: serve the folder from anywhere, or ship it inside
// the extension (which opens editor.html?id=<recording>).
import { copyFileSync, cpSync, mkdirSync, rmSync, statSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const dist = join(root, "dist");
// node_modules/@domcast/core is the workspace package (its exports hide package.json).
const coreDir = join(root, "node_modules/@domcast/core");
const playerDir = join(root, "node_modules/@domcast/player");

rmSync(dist, { recursive: true, force: true });
mkdirSync(dist, { recursive: true });
cpSync(join(root, "public"), dist, { recursive: true });
await build({
  entryPoints: [join(root, "src/editor.ts")],
  outfile: join(dist, "editor.js"),
  bundle: true,
  minify: true,
  format: "esm",
  platform: "browser",
  target: ["es2022"],
  conditions: ["browser"],
  legalComments: "none",
});
copyFileSync(join(coreDir, "dist/core_bg.wasm"), join(dist, "core_bg.wasm"));
copyFileSync(join(playerDir, "dist/media.min.js"), join(dist, "media.min.js"));
for (const f of ["index.html", "editor.css", "editor.js", "core_bg.wasm", "media.min.js"]) {
  console.log(`  editor/dist/${f.padEnd(14)} ${String(statSync(join(dist, f)).size).padStart(8)} B`);
}
