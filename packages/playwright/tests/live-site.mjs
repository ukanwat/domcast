// Real-site check (network; not part of `pnpm test`):
//   node tests/live-site.mjs [url]
// Records the same live tab at the same time with attachDomcast (WASM engine over a Playwright
// CDPSession) and `domcast rec --cdp` (the native CLI attached to the same browser), then
// compares both files' end states with each other and with the engine's final state read.
import { execFile } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright-core";
import { recordingMetrics } from "@domcast/engine";
import { verify } from "@domcast/core";
import { attachDomcast } from "../dist/index.js";
import { CHROME, cliBinary, metricsDiff, sleep } from "../../engine/tests/harness.mjs";

const url = process.argv[2] ?? "https://news.ycombinator.com/";
const RECORD_MS = 5000;
const port = 9300 + Math.floor(Math.random() * 500);
const out = mkdtempSync(join(tmpdir(), "dcast-live-"));

const browser = await chromium.launch({
  executablePath: CHROME,
  headless: true,
  args: ["--no-sandbox", `--remote-debugging-port=${port}`],
});
const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
await page.goto(url, { waitUntil: "load" });
await sleep(2000);

const cliOut = join(out, "cli.dcast");
const cli = new Promise((resolve, reject) =>
  execFile(
    cliBinary(),
    ["rec", "-o", cliOut, "--cdp", String(port), "--target", new URL(page.url()).host, "--duration", `${RECORD_MS + 1500}ms`, "--json", "-q"],
    { env: { ...process.env, CHROME_NO_SANDBOX: "1" }, timeout: 120_000 },
    (err, stdout) => (err ? reject(err) : resolve(JSON.parse(stdout))),
  ),
);
const cast = await attachDomcast(page);
await sleep(500);
await page.mouse.wheel(0, 600);
await sleep(RECORD_MS);
await page.mouse.wheel(0, -600);
await sleep(500);
const { bytes, report } = await cast.stop();
const cliJson = await cli;
await browser.close();

writeFileSync(join(out, "wasm.dcast"), bytes);
const cliBytes = readFileSync(cliOut);
const wasm = await recordingMetrics(bytes);
const native = await recordingMetrics(cliBytes);
const result = {
  url,
  wasm: { bytes: bytes.length, elements: wasm.elements, words: wasm.words, selfCheck: report.selfCheck, verify: (await verify(bytes)).ok },
  cli: { bytes: cliBytes.length, elements: native.elements, words: native.words, selfCheck: cliJson.self_check, verify: (await verify(cliBytes)).ok },
  wasmVsFinal: metricsDiff(wasm, report.final) || "identical",
  wasmVsCli: metricsDiff(wasm, native) || "identical",
  files: out,
};
console.log(JSON.stringify(result, null, 2));
process.exit(result.wasmVsFinal === "identical" && report.selfCheck?.ok ? 0 : 1);
