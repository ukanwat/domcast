// Real Chrome, real Playwright: attachDomcast records through the WASM engine over a CDPSession.
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { chromium, type Browser } from "playwright-core";
import { recordingMetrics } from "@domcast/engine";
import { search, verify } from "@domcast/core";
// @ts-expect-error untyped shared test harness
import { CHROME, cliBinary, cliRecord, metricsDiff, serve, sleep } from "../../engine/tests/harness.mjs";
import { attachDomcast } from "../src";

const RECORD_MS = 2500;

describe.skipIf(!CHROME)("attachDomcast (real Chrome)", () => {
  let browser: Browser;
  let fixtures: { port: number; close(): void };

  beforeAll(async () => {
    fixtures = await serve();
    browser = await chromium.launch({ executablePath: CHROME, headless: true, args: ["--no-sandbox"] });
  });
  afterAll(async () => {
    await browser?.close();
    fixtures?.close();
  });

  it("records interactions; the file verifies and its end state equals the engine's final state", async () => {
    const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    const cast = await attachDomcast(page, { url: `http://127.0.0.1:${fixtures.port}/index.html` });
    await page.waitForLoadState("load");
    // The page adds two timed items at 150/300 ms; click after them so the clicked items are 3 and 4.
    await page.waitForFunction(() => document.querySelectorAll("#list li").length === 2);
    await page.fill("#name", "Ada");
    await page.click("#add");
    await page.click("#add");
    expect(await cast.mark("two-clicks", { label: "Two items added" })).toBeGreaterThan(0);
    await sleep(800);
    const { bytes, report } = await cast.stop();
    await page.close();

    expect(report.selfCheck?.ok, JSON.stringify(report.selfCheck)).toBe(true);
    expect(report.selfCheck?.corrected).toBe(false);
    const replay = await recordingMetrics(bytes);
    expect(metricsDiff(replay, report.final)).toBe("");
    expect(replay.tags.li).toBe(4);
    // Shadow roots (open and closed) and both frames, incl. the out-of-process one.
    for (const text of ["Clicked 4", "Open shadow words", "Closed shadow words", "late frame text cross", "late frame text same"]) {
      expect((await search(bytes, text)).length, text).toBeGreaterThan(0);
    }
    const v = await verify(bytes);
    expect(v.ok, JSON.stringify(v.violations)).toBe(true);
  }, 60_000);

  it.skipIf(!cliBinary())("matches a `domcast rec` recording of the same page", async () => {
    const url = `http://127.0.0.1:${fixtures.port}/index.html`;
    const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    const cast = await attachDomcast(page, { url });
    await sleep(RECORD_MS);
    const { bytes, report } = await cast.stop();
    await page.close();
    const cli = await cliRecord(url, RECORD_MS);

    expect(report.selfCheck?.ok).toBe(true);
    expect(cli.json.self_check.ok).toBe(true);
    const wasm = await recordingMetrics(bytes);
    const native = await recordingMetrics(cli.bytes);
    expect(metricsDiff(wasm, report.final)).toBe("");
    expect(metricsDiff(wasm, native)).toBe("");
    console.log(
      `parity: wasm ${wasm.elements} elements / ${wasm.words} words (${bytes.length} B), ` +
        `cli ${native.elements} / ${native.words} (${cli.bytes.length} B)`,
    );
  }, 90_000);
});
