// @vitest-environment node
// Importing any entry of the package needs no DOM, so a page can be rendered on a server
// (Next, Astro, …): the element is defined only in a browser.
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";
import { expect, it } from "vitest";

const root = path.join(import.meta.dirname, "..");

it("the element's module loads without a DOM", async () => {
  expect("HTMLElement" in globalThis).toBe(false);
  const m = await import("../src/element");
  expect(() => m.defineDomcastElement()).not.toThrow();
});

it("every published entry loads in Node", () => {
  const { exports } = JSON.parse(readFileSync(path.join(root, "package.json"), "utf8"));
  const names = Object.keys(exports).map((k) => `@domcast/player${k.slice(1)}`);
  expect(names).toContain("@domcast/player/element");
  const code = `for (const n of ${JSON.stringify(names)}) await import(n).catch((e) => { console.error(n, e); process.exitCode = 1; });`;
  execFileSync(process.execPath, ["--input-type=module", "-e", code], { cwd: root, stdio: "pipe" });
});
