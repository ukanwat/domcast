// @domcast/engine over a raw CDP pipe (flattened sessions, no Playwright, no extension):
// the recording self-checks, its end state equals the engine's final state read, and the
// out-of-process iframe is recorded through a child session.
import assert from "node:assert/strict";
import { test } from "node:test";
import { record, recordingMetrics } from "../lib/node.js";
import { CHROME, launchChromePipe, metricsDiff, serve, sleep } from "./harness.mjs";

test("records a page through any JS CDP transport", { skip: !CHROME && "no Chrome" }, async () => {
  const site = await serve();
  const chrome = launchChromePipe();
  try {
    const { targetId } = await chrome.send("Target.createTarget", { url: "about:blank" });
    const { sessionId: page } = await chrome.send("Target.attachToTarget", { targetId, flatten: true });
    const transport = {
      send: (sessionId, method, params) => chrome.send(method, params, sessionId ?? page),
      subscribe: (listener) =>
        chrome.on((msg) => {
          if (!msg.sessionId) return;
          listener(msg.method, msg.params ?? {}, msg.sessionId === page ? undefined : msg.sessionId);
        }),
    };
    const rec = await record(transport, { url: `http://127.0.0.1:${site.port}/index.html`, emulate: true });
    assert.equal(rec.keyframe, true);
    await sleep(1500);
    assert.ok((await rec.mark("settled")) > 0);
    const { bytes, report } = await rec.stop();
    assert.equal(report.selfCheck.ok, true, JSON.stringify(report.selfCheck));
    const replay = await recordingMetrics(bytes);
    assert.equal(metricsDiff(replay, report.final), "");
    assert.equal(replay.tags.li, 2);
    assert.equal(replay.tags.iframe, 2);
    // "Frame body words" + "late frame text same|cross" in each frame.
    assert.ok(replay.words >= 40, `words ${replay.words}`);
    await assert.rejects(rec.stop(), /already stopped/);
  } finally {
    chrome.close();
    site.close();
  }
});
