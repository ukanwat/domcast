// Adds ".js" to the relative imports of a package's .d.ts files. tsc copies them as the source
// writes them ("./types"), and TypeScript with moduleResolution node16/nodenext then finds no types.
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import path from "node:path";

export function addDtsExtensions(dir) {
  for (const f of readdirSync(dir).filter((f) => f.endsWith(".d.ts"))) {
    const file = path.join(dir, f);
    writeFileSync(file, readFileSync(file, "utf8").replace(/(\bfrom |\bimport\()"(\.\/[\w./-]+?)(?:\.js)?"/g, '$1"$2.js"'));
  }
}
