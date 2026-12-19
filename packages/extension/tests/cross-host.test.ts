// One recorder, three hosts: the same local fixture recorded by the CLI (`domcast rec --cdp`,
// native engine), by @domcast/playwright (WASM engine over a Playwright CDPSession) and by the
// extension (WASM engine over chrome.debugger) gives the same file, byte for byte, after one
// documented normalisation:
//   - every event's `t`, `meta.durationMs`, `meta.createdAt` and the page/marker times are set to
//     0 (wall-clock timing differs between runs; the order of events does not);
//   - `meta.generator` is set to "" (it names the host);
//   - node ids are renumbered in document order (they are Chrome's backend node ids, which
//     Chrome hands out in the order a client first asks for nodes, so they differ by host).
// Everything else (every event and its payload, every asset's bytes, the asset table, the
// header flags) must be identical. Each host records in its own fresh Chrome, launched the same
// way, on a fresh tab of the fixture, for the same time, with no input.
import { mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { gunzipSync } from "node:zlib";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { chromium } from "playwright-core";
import {
  CHROME, cliBinary, launchChromePipe, serve, sleep,
  // @ts-expect-error untyped shared test harness
} from "../../engine/tests/harness.mjs";
// @ts-expect-error built package (pnpm build)
import { attachDomcast } from "../../playwright/dist/index.js";

const DIST = resolve(__dirname, "../dist");
const RECORD_MS = 2500;
const SETTLE_MS = 1500;

/** The normalised form of a `.dcast` file: its JSON with times and the host's name cleared
 *  (see the top of this file), and its flags and asset section as they are. */
export function normalise(bytes: Uint8Array): { json: string; flags: number; assets: Buffer } {
  const b = Buffer.from(bytes);
  const metaLen = b.readUInt32LE(8);
  const doc = JSON.parse(gunzipSync(b.subarray(16, 16 + metaLen)).toString("utf8"));
  doc.meta.createdAt = "";
  doc.meta.generator = "";
  doc.meta.durationMs = 0;
  for (const p of doc.meta.pages ?? []) p.t = 0;
  for (const m of doc.meta.markers ?? []) m.t = 0;
  for (const ev of doc.events) ev[0] = 0;
  renumberNodeIds(doc);
  return { json: JSON.stringify(doc, null, 1), flags: b.readUInt32LE(12), assets: b.subarray(16 + metaLen) };
}

/** Renumbers node ids 1, 2, ... in the order nodes first appear (keyframe trees, depth first),
 *  in the tree tuples and the per-node frame lists. A field that holds a node id and is not
 *  listed here keeps its raw id, so the comparison fails rather than hides a difference. */
function renumberNodeIds(doc: any): void {
  const ids = new Map<number, number>();
  const map = (id: number) => {
    if (!ids.has(id)) ids.set(id, ids.size + 1);
    return ids.get(id)!;
  };
  const walk = (n: any): void => {
    if (!Array.isArray(n) || typeof n[0] !== "number" || typeof n[1] !== "string") return;
    n[0] = map(n[0]);
    if (n[1] === "#f") return frame(n[2]);
    for (const x of n) if (Array.isArray(x)) for (const c of x) walk(c);
  };
  const frame = (f: any): void => {
    walk(f.tree);
    for (const i of f.inputs ?? []) i.id = map(i.id);
    for (const t of f.topLayer ?? []) t.id = map(t.id);
    for (const k of ["sizes", "anims", "vstyle"]) for (const e of f[k] ?? []) e[0] = map(e[0]);
    for (const t of f.trans ?? []) t.id = map(t.id);
    if (f.opaque) f.opaque = f.opaque.map(map);
  };
  for (const ev of doc.events) if (ev[1] === "kf") frame(ev[2].frame);
}

type Host = "cli" | "playwright" | "extension";

describe.skipIf(!CHROME || !cliBinary())("cross-host: CLI, Playwright and extension write the same file", () => {
  let fixtures: { port: number; close(): void };
  const out = mkdtempSync(join(tmpdir(), "dcast-hosts-"));

  beforeAll(async () => {
    fixtures = await serve();
  });
  afterAll(() => fixtures?.close());

  /** A fresh Chrome (the extension loaded, a debugging port) with one tab on the fixture. */
  async function browser() {
    const port = 9800 + Math.floor(Math.random() * 1000);
    const downloads = mkdtempSync(join(tmpdir(), "dcast-dl-"));
    // The extension's chrome.debugger would otherwise show an infobar that shortens the page.
    const chrome = launchChromePipe({ args: [`--remote-debugging-port=${port}`, "--silent-debugger-extension-api"], downloadDir: downloads });
    const { id } = await chrome.send("Extensions.loadUnpacked", { path: DIST });
    const url = `http://127.0.0.1:${fixtures.port}/index.html`;
    const { targetId } = await chrome.send("Target.createTarget", { url });
    await sleep(SETTLE_MS);
    return { chrome, port, id, url, targetId, downloads };
  }

  async function record(host: Host): Promise<Uint8Array> {
    const b = await browser();
    try {
      if (host === "cli") {
        const file = join(out, "cli.dcast");
        await promisify(execFile)(
          cliBinary(),
          ["rec", "-o", file, "--cdp", String(b.port), "--target", b.targetId, "--duration", `${RECORD_MS}ms`, "--json", "-q"],
          { env: { ...process.env, CHROME_NO_SANDBOX: "1" }, timeout: RECORD_MS + 60_000 },
        );
        return new Uint8Array(readFileSync(file));
      }
      if (host === "playwright") {
        const pw = await chromium.connectOverCDP(`http://127.0.0.1:${b.port}`);
        const page = pw.contexts().flatMap((c) => c.pages()).find((p) => p.url() === b.url)!;
        const cast = await attachDomcast(page);
        await sleep(RECORD_MS);
        const { bytes } = await cast.stop();
        await pw.close();
        return bytes;
      }
      let worker;
      for (let i = 0; i < 50 && !worker; i++) {
        const { targetInfos } = await b.chrome.send("Target.getTargets");
        worker = targetInfos.find((t: any) => t.type === "service_worker" && t.url === `chrome-extension://${b.id}/background.js`);
        if (!worker) await sleep(100);
      }
      const sw = (await b.chrome.send("Target.attachToTarget", { targetId: worker.targetId, flatten: true })).sessionId;
      const tabId = await b.chrome.evaluate(sw, `chrome.tabs.query({}).then((ts) => ts.find((t) => t.url === ${JSON.stringify(b.url)})?.id)`);
      await b.chrome.evaluate(sw, `domcast.start(${tabId}).then((s) => s.state)`);
      await sleep(RECORD_MS);
      const status = await b.chrome.evaluate(sw, `domcast.stop(undefined, { openEditor: false })`);
      for (let i = 0; i < 100; i++) {
        if (readdirSync(b.downloads).includes(status.last.name)) {
          const bytes = new Uint8Array(readFileSync(join(b.downloads, status.last.name)));
          if (bytes.length === status.last.bytes) return bytes;
        }
        await sleep(100);
      }
      throw new Error("extension download never finished");
    } finally {
      b.chrome.close();
    }
  }

  it("records the fixture identically in every host", async () => {
    const files: Record<string, ReturnType<typeof normalise>> = {};
    for (const host of ["cli", "playwright", "extension"] as Host[]) {
      const bytes = await record(host);
      writeFileSync(join(out, `${host}.dcast`), bytes);
      files[host] = normalise(bytes);
      writeFileSync(join(out, `${host}.json`), files[host].json);
    }
    for (const host of ["playwright", "extension"]) {
      expect(files[host].json, `${host} vs cli (normalised JSON in ${out})`).toBe(files.cli.json);
      expect(files[host].flags, `${host} flags`).toBe(files.cli.flags);
      expect(files[host].assets.equals(files.cli.assets), `${host} asset bytes vs cli`).toBe(true);
    }
    console.log(`cross-host: identical after normalisation (${files.cli.json.length} B JSON, ${files.cli.assets.length} B assets) in ${out}`);
  }, 180_000);
});
