import { existsSync, readFileSync, statSync } from "node:fs";
import { join, resolve } from "node:path";
import { describe, expect, it } from "vitest";

const distDir = resolve(__dirname, "../dist");

interface ManifestV3 {
  manifest_version: number;
  name: string;
  version: string;
  permissions: string[];
  optional_host_permissions?: string[];
  background: { service_worker: string; type?: string };
  action: {
    default_popup: string;
    default_icon: Record<string, string>;
  };
  icons: Record<string, string>;
}

const PNG_SIG = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

function assertValidPng(filePath: string, expectedSize: number): void {
  expect(existsSync(filePath), `Missing PNG icon: ${filePath}`).toBe(true);
  const buf = readFileSync(filePath);
  expect(buf.byteLength).toBeGreaterThan(24);
  expect(Array.from(buf.subarray(0, 8))).toEqual(PNG_SIG);
  expect(buf.toString("ascii", 12, 16)).toBe("IHDR");
  expect(buf.readUInt32BE(16)).toBe(expectedSize);
  expect(buf.readUInt32BE(20)).toBe(expectedSize);
}

describe("dist/manifest.json (Chrome MV3 integrity)", () => {
  it("is valid MV3 with least-privilege permissions and optional <all_urls>", () => {
    const manifestPath = join(distDir, "manifest.json");
    expect(existsSync(manifestPath)).toBe(true);
    const manifest = JSON.parse(readFileSync(manifestPath, "utf8")) as ManifestV3;

    expect(manifest.manifest_version).toBe(3);
    expect(manifest.name).toBe("domcast");
    expect(manifest.version).toBe("1.0.0");
    expect(manifest.background.service_worker).toBe("background.js");
    expect(manifest.background.type).toBe("module");

    // Required least-privilege permissions
    for (const perm of [
      "activeTab",
      "scripting",
      "webNavigation",
      "storage",
      "offscreen",
      "tabCapture",
      "downloads",
    ]) {
      expect(manifest.permissions).toContain(perm);
    }
    expect(manifest.optional_host_permissions).toContain("<all_urls>");
  });

  it("includes every file and valid PNG icon referenced in manifest.json", () => {
    const manifest = JSON.parse(
      readFileSync(join(distDir, "manifest.json"), "utf8"),
    ) as ManifestV3;

    expect(existsSync(join(distDir, manifest.background.service_worker))).toBe(true);
    expect(existsSync(join(distDir, manifest.action.default_popup))).toBe(true);

    for (const size of ["16", "32", "48", "128"]) {
      const iconRel = manifest.icons[size];
      const actionIconRel = manifest.action.default_icon[size];
      expect(iconRel).toBeTruthy();
      expect(actionIconRel).toBe(iconRel);
      assertValidPng(join(distDir, iconRel), Number(size));
    }
  });

  it("bundles all runtime scripts, HTML pages, capture hook, and standalone player", () => {
    const requiredFiles = [
      "background.js",
      "content.js",
      "page-bridge.js",
      "capture-hook.iife.js",
      "player.min.js",
      "popup.html",
      "popup.css",
      "popup.js",
      "offscreen.html",
      "offscreen.js",
      "studio.html",
      "studio.css",
      "studio.js",
      "icons/icon.svg",
    ];
    for (const file of requiredFiles) {
      const full = join(distDir, file);
      expect(existsSync(full), `Missing dist file: ${file}`).toBe(true);
      expect(statSync(full).size, `Empty dist file: ${file}`).toBeGreaterThan(0);
    }
  });
});
