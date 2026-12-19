import { existsSync, readFileSync, statSync } from "node:fs";
import { join, resolve } from "node:path";
import { describe, expect, it } from "vitest";

const distDir = resolve(__dirname, "../dist");
const PNG_SIG = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

describe("dist/manifest.json (Chrome MV3)", () => {
  const manifest = JSON.parse(readFileSync(join(distDir, "manifest.json"), "utf8"));

  it("is MV3 with only the permissions the thin shell needs", () => {
    expect(manifest.manifest_version).toBe(3);
    expect(manifest.background).toEqual({ service_worker: "background.js", type: "module" });
    expect([...manifest.permissions].sort()).toEqual(["debugger", "downloads", "tabs"]);
    expect(manifest.content_scripts).toBeUndefined();
    expect(manifest.host_permissions).toBeUndefined();
    // WebAssembly (the engine, the editor's core) needs wasm-unsafe-eval; nothing else.
    expect(manifest.content_security_policy.extension_pages).toBe("script-src 'self' 'wasm-unsafe-eval'; object-src 'self';");
  });

  it("ships every referenced file and valid icons", () => {
    for (const f of ["background.js", "engine_bg.wasm", "popup.html", "popup.css", "popup.js", "editor.html", "editor.js", "editor.css", "core_bg.wasm"]) {
      expect(existsSync(join(distDir, f)), f).toBe(true);
      expect(statSync(join(distDir, f)).size, f).toBeGreaterThan(0);
    }
    for (const size of ["16", "32", "48", "128"]) {
      expect(manifest.action.default_icon[size]).toBe(manifest.icons[size]);
      const buf = readFileSync(join(distDir, manifest.icons[size]));
      expect(Array.from(buf.subarray(0, 8))).toEqual(PNG_SIG);
      expect(buf.readUInt32BE(16)).toBe(Number(size));
    }
  });

  it("contains no page-side capture code", () => {
    const bg = readFileSync(join(distDir, "background.js"), "utf8");
    for (const banned of ["chrome.scripting", "executeScript", "MutationObserver", "cssRules", "XMLSerializer", "outerHTML"]) {
      expect(bg.includes(banned), banned).toBe(false);
    }
  });
});
