// The standalone editor in real headless Chrome: open a .dcast through the file picker, redact
// PII, trim, undo and export; the exported archive is checked with @domcast/core (the CLI's code).
import { readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { chromium, type Browser, type Page } from "playwright-core";
import { decode, verify, verifyNoPii } from "@domcast/core";
// @ts-expect-error untyped shared test harness
import { CHROME, serve } from "../../engine/tests/harness.mjs";

const DIST = resolve(__dirname, "../dist");
const FIXTURE = resolve(__dirname, "../../core/tests/fixtures/dashboard.dcast");

describe.skipIf(!CHROME)("editor (real Chrome)", () => {
  let browser: Browser;
  let site: { port: number; close(): void };
  let page: Page;

  beforeAll(async () => {
    site = await serve(DIST);
    browser = await chromium.launch({ executablePath: CHROME, headless: true, args: ["--no-sandbox"] });
    page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    await page.goto(`http://127.0.0.1:${site.port}/index.html`);
  });
  afterAll(async () => {
    await browser?.close();
    site?.close();
  });

  const current = async () => new Uint8Array(await page.evaluate(() => [...(globalThis as any).domcastEditor.current()]));

  it("opens, redacts PII, trims, undoes and exports", async () => {
    const original = new Uint8Array(readFileSync(FIXTURE));
    expect((await verifyNoPii(original)).ok).toBe(false);
    await page.setInputFiles("#file", FIXTURE);
    await page.waitForSelector("#work:not([hidden])");
    expect(await page.textContent("#status")).toContain("Opened dashboard.dcast");
    expect(await page.isHidden("#drop")).toBe(true);
    expect((await current()).length).toBe(original.length);

    await page.click("#redact-pii");
    await page.waitForFunction(() => document.getElementById("status")?.textContent === "Redacted PII");
    const redacted = await current();
    expect((await verifyNoPii(redacted)).ok).toBe(true);

    const before = (await decode(redacted)).doc.meta.durationMs;
    await page.fill("#trim-start", "500");
    await page.fill("#trim-end", "1500");
    await page.click("#trim");
    await page.waitForFunction(() => document.getElementById("status")?.textContent?.startsWith("Trimmed"));
    const trimmed = (await decode(await current())).doc.meta.durationMs;
    expect(trimmed).toBeLessThan(before);
    expect(trimmed).toBeLessThanOrEqual(1000);

    await page.click("#undo");
    await page.waitForFunction(() => document.getElementById("status")?.textContent === "Undone");
    expect((await decode(await current())).doc.meta.durationMs).toBe(before);
    expect(await page.inputValue("#trim-end")).toBe(String(before));

    await page.fill("#trim-start", "500");
    await page.fill("#trim-end", "1500");
    await page.click("#trim");
    await page.waitForFunction(() => document.getElementById("status")?.textContent?.startsWith("Trimmed"));
    const [download] = await Promise.all([page.waitForEvent("download"), page.click("#export")]);
    const exported = new Uint8Array(readFileSync(await download.path()));
    expect(download.suggestedFilename()).toBe("dashboard.dcast");
    expect((await verify(exported)).ok).toBe(true);
    expect((await verifyNoPii(exported)).ok).toBe(true);
    expect((await decode(exported)).doc.meta.durationMs).toBe(trimmed);

    const shot = join(tmpdir(), "domcast-editor-standalone.png");
    writeFileSync(shot, await page.screenshot());
    console.log(`editor screenshot ${shot}`);
  }, 60_000);

  it("plays a recording with pixel tiles (loads the media.min.js it ships)", async () => {
    const tiles = resolve(__dirname, "../../../crates/domcast-format/tests/fixtures/canvas2d-tiles.dcast");
    const p = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    const errors: string[] = [];
    const media: number[] = [];
    p.on("console", (m) => m.type() === "error" && errors.push(m.text()));
    p.on("pageerror", (e) => errors.push(String(e)));
    p.on("response", (r) => r.url().endsWith("/media.min.js") && media.push(r.status()));
    await p.goto(`http://127.0.0.1:${site.port}/index.html`);
    await p.setInputFiles("#file", tiles);
    await p.waitForSelector("#work:not([hidden])");
    // The canvas shows its tile as an image (its decoded frame as the canvas's background), with
    // no <video> anywhere: the same in every engine.
    await p.waitForFunction(() => {
      const doc = document.querySelector("iframe")?.contentDocument;
      const c = doc?.querySelector("canvas");
      return !!c && getComputedStyle(c).backgroundImage.startsWith("url(") && doc!.querySelectorAll("video").length === 0;
    }, undefined, { timeout: 15_000 });
    expect(media).toEqual([200]);
    expect(errors).toEqual([]);
    const shot = join(tmpdir(), "domcast-editor-tiles.png");
    writeFileSync(shot, await p.screenshot());
    console.log(`editor tiles screenshot ${shot}`);
    await p.close();
  }, 60_000);
});
