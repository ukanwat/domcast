// The unpacked extension in headless Chrome: record/stop driven through its service worker
// (no synthetic OS input), chrome.debugger as the engine's transport. Asserts the download,
// the self-check, the editor handoff, and parity with `domcast rec` on the same page.
import { mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { recordingMetrics } from "@domcast/engine";
import {
  CHROME, cliBinary, cliRecord, launchChromePipe, metricsDiff, serve, sleep,
  // @ts-expect-error untyped shared test harness
} from "../../engine/tests/harness.mjs";

const DIST = resolve(__dirname, "../dist");
const RECORD_MS = 2500;
const SETTLE_MS = 1500;

type Chrome = ReturnType<typeof launchChromePipe>;

describe.skipIf(!CHROME)("extension (unpacked, headless Chrome)", () => {
  let chrome: Chrome;
  let sw: string;
  let fixtures: { port: number; close(): void };
  const downloads = mkdtempSync(join(tmpdir(), "dcast-dl-"));

  beforeAll(async () => {
    fixtures = await serve();
    chrome = launchChromePipe({ downloadDir: downloads });
    const { id } = await chrome.send("Extensions.loadUnpacked", { path: DIST });
    let worker;
    for (let i = 0; i < 50 && !worker; i++) {
      const { targetInfos } = await chrome.send("Target.getTargets");
      worker = targetInfos.find((t: any) => t.type === "service_worker" && t.url === `chrome-extension://${id}/background.js`);
      if (!worker) await sleep(100);
    }
    expect(worker, "extension service worker").toBeTruthy();
    sw = (await chrome.send("Target.attachToTarget", { targetId: worker.targetId, flatten: true })).sessionId;
  }, 30_000);

  afterAll(() => {
    chrome?.close();
    fixtures?.close();
  });

  /** Opens `url` in a tab, waits for it to settle, and returns its tab id and page session. */
  async function openTab(url: string) {
    const { targetId } = await chrome.send("Target.createTarget", { url });
    const { sessionId } = await chrome.send("Target.attachToTarget", { targetId, flatten: true });
    await sleep(SETTLE_MS);
    const tabId = await chrome.evaluate(sw, `chrome.tabs.query({}).then((ts) => ts.find((t) => t.url === ${JSON.stringify(url)})?.id)`);
    return { tabId: tabId as number, targetId, page: sessionId };
  }

  /** Waits for a finished download: the file exists with the size the extension reported (it
   *  can appear before its bytes are written). */
  async function download(name: string, size: number): Promise<Uint8Array> {
    for (let i = 0; i < 100; i++) {
      if (readdirSync(downloads).includes(name)) {
        const bytes = new Uint8Array(readFileSync(join(downloads, name)));
        if (bytes.length === size) return bytes;
      }
      await sleep(100);
    }
    throw new Error(`download ${name} (${size} B) never finished`);
  }

  it("records a tab; the download verifies, equals the engine's final state, and opens in the editor", async () => {
    const { tabId, page } = await openTab(`http://127.0.0.1:${fixtures.port}/index.html`);
    const started = await chrome.evaluate(sw, `domcast.start(${tabId}).then((s) => s.state)`);
    expect(started).toBe("recording");
    await chrome.evaluate(page, `document.getElementById("name").value = "Ada"; document.getElementById("add").click(); 1`);
    await sleep(800);
    const status = await chrome.evaluate(sw, `domcast.stop().then((s) => s)`);
    expect(status.state).toBe("idle");
    const { name, report, id } = status.last;
    const bytes = await download(name, status.last.bytes);
    expect(report.selfCheck.ok, JSON.stringify(report.selfCheck)).toBe(true);
    const replay = await recordingMetrics(bytes);
    expect(metricsDiff(replay, report.final)).toBe("");
    expect(replay.tags.li).toBe(3);

    // Stop opened the editor on this recording.
    let editor;
    for (let i = 0; i < 50 && !editor; i++) {
      const { targetInfos } = await chrome.send("Target.getTargets");
      editor = targetInfos.find((t: any) => t.url.endsWith(`/editor.html?id=${encodeURIComponent(id)}`));
      if (!editor) await sleep(100);
    }
    expect(editor, "editor tab").toBeTruthy();
    const { sessionId: ed } = await chrome.send("Target.attachToTarget", { targetId: editor.targetId, flatten: true });
    let loaded = 0;
    for (let i = 0; i < 100 && loaded !== bytes.length; i++) {
      loaded = await chrome.evaluate(ed, `globalThis.domcastEditor?.current()?.length ?? 0`);
      if (loaded !== bytes.length) await sleep(100);
    }
    expect(loaded).toBe(bytes.length);
    await chrome.send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false }, ed);
    await sleep(500);
    const shot = await chrome.send("Page.captureScreenshot", { format: "png" }, ed);
    writeFileSync(join(downloads, "editor.png"), Buffer.from(shot.data, "base64"));
    console.log(`extension: ${bytes.length} B, ${replay.elements} elements / ${replay.words} words; editor screenshot ${join(downloads, "editor.png")}`);
  }, 60_000);

  it.skipIf(!cliBinary())("matches a `domcast rec` recording of the same page", async () => {
    const url = `http://127.0.0.1:${fixtures.port}/index.html?parity`;
    const { tabId } = await openTab(url);
    await chrome.evaluate(sw, `domcast.start(${tabId}).then((s) => s.state)`);
    await sleep(RECORD_MS);
    const status = await chrome.evaluate(sw, `domcast.stop(undefined, { openEditor: false })`);
    const bytes = await download(status.last.name, status.last.bytes);
    const cli = await cliRecord(url, RECORD_MS);

    expect(status.last.report.selfCheck.ok).toBe(true);
    expect(cli.json.self_check.ok).toBe(true);
    const ext = await recordingMetrics(bytes);
    const native = await recordingMetrics(cli.bytes);
    expect(metricsDiff(ext, status.last.report.final)).toBe("");
    expect(metricsDiff(ext, native)).toBe("");
    console.log(`parity: extension ${ext.elements} elements / ${ext.words} words (${bytes.length} B), cli ${native.elements} / ${native.words} (${cli.bytes.length} B)`);
  }, 90_000);
});
