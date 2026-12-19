// Browser smoke: load the web build in headless Chrome, run decode/inspect/patch/redactPii/
// verify and the lazily loaded opt module on a fixture, and check the results equal Node's.
// Set CHROME to override the Chrome binary; SMOKE_PNG to keep the screenshot somewhere.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { dirname, extname, join, normalize, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import * as core from "../lib/node.js";
import { opt } from "../lib/opt.node.js";

const pkgDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const MIME = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm", ".dcast": "application/octet-stream" };
const sha = (b) => createHash("sha256").update(b).digest("hex");

test("web build runs in headless Chrome and matches Node", { skip: !existsSync(CHROME) && `no Chrome at ${CHROME}` }, async () => {
  let resolveReport;
  const reported = new Promise((r) => (resolveReport = r));
  const server = createServer((req, res) => {
    if (req.method === "POST" && req.url === "/__report") {
      let body = "";
      req.on("data", (c) => (body += c));
      req.on("end", () => {
        res.end();
        resolveReport(JSON.parse(body));
      });
      return;
    }
    const path = normalize(join(pkgDir, decodeURIComponent(new URL(req.url, "http://x").pathname)));
    if (!path.startsWith(pkgDir) || !existsSync(path)) {
      res.statusCode = 404;
      return res.end();
    }
    res.setHeader("content-type", MIME[extname(path)] ?? "application/octet-stream");
    res.end(readFileSync(path));
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const url = `http://127.0.0.1:${server.address().port}/tests/browser/smoke.html`;
  const profile = mkdtempSync(join(tmpdir(), "domcast-core-chrome-"));
  const png = process.env.SMOKE_PNG || join(profile, "smoke.png");
  const chrome = spawn(CHROME, [
    "--headless=new", "--mute-audio", "--no-sandbox", "--disable-gpu", "--no-first-run",
    `--user-data-dir=${profile}`, "--window-size=1100,1300",
    "--virtual-time-budget=30000", `--screenshot=${png}`, url,
  ], { stdio: "ignore" });
  const exited = new Promise((r) => chrome.on("exit", r));
  let timer;
  try {
    const timeout = new Promise((_, rej) => {
      timer = setTimeout(() => rej(new Error("no report from Chrome in 60s")), 60_000);
    });
    const report = await Promise.race([reported, timeout]);
    await Promise.race([exited, timeout]);
    assert.equal(report.ok, true, report.error);

    const bytes = readFileSync(join(pkgDir, "tests/fixtures/todo.dcast"));
    assert.deepEqual(report.summary, await core.inspect(bytes));
    assert.deepEqual(report.at, await core.inspect(bytes, { at: 3000, selector: "#list" }));
    const rules = [
      { op: "redact", selector: ".user-email" },
      { op: "replace", match: "re:/release/i", with: "launch" },
    ];
    const patched = await core.patch(bytes, rules);
    assert.deepEqual(report.patch, { report: patched.report, sha256: sha(patched.bytes), bytes: patched.bytes.length });
    assert.ok(patched.report.total_matches >= 2);
    assert.match(report.patchedAt.content, /launch notes/);
    assert.doesNotMatch(report.patchedAt.content, /alice\.smith/);
    const redacted = await core.redactPii(bytes);
    assert.deepEqual(report.redactPii, { report: redacted.report, sha256: sha(redacted.bytes) });
    assert.deepEqual(report.verify, await core.verify(bytes));
    const optimized = await opt(bytes);
    assert.deepEqual(report.opt, { report: optimized.report, sha256: sha(optimized.bytes) });
    assert.ok(existsSync(png), "Chrome wrote a screenshot");
  } finally {
    clearTimeout(timer);
    chrome.kill();
    server.close();
    if (!process.env.SMOKE_PNG) rmSync(profile, { recursive: true, force: true });
  }
});
