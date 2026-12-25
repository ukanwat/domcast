// @domcast/engine over a raw CDP pipe (flattened sessions, no Playwright, no extension):
// the recording self-checks, its end state equals the engine's final state read, and the
// out-of-process iframe is recorded through a child session.
import assert from "node:assert/strict";
import { test } from "node:test";
import { gunzipSync } from "node:zlib";
import { record as recordPage, recordingMetrics } from "../lib/node.js";
import { CHROME, launchChromePipe, metricsDiff, serve, sleep } from "./harness.mjs";

const opened = [];
/** `record`, ended with its test whatever happens in it (a recording left running keeps the
 *  process alive). */
const record = async (...args) => {
  const rec = await recordPage(...args);
  opened.push(rec);
  return rec;
};

/** Closes a test's Chrome and site, then its recordings (which then wait on nothing). */
async function end(chrome, site) {
  chrome.close();
  site.server.closeAllConnections();
  site.close();
  await Promise.all(opened.splice(0).map((rec) => rec.stop().catch(() => {})));
}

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
    await end(chrome, site);
  }
});

// A JS dialog blocks the page (it answers no Runtime/DOM command until the dialog closes). The
// engine sees it ahead of its event loop, as the native recorder does: reads hold while it is
// open and resume when its driver answers it, each open and close is a `dialog` mark, and stop
// with a dialog open does not wait on the page (its last state read stands), even one opened
// after the last tick.
test("a JS dialog holds reads and never holds stop", { skip: !CHROME && "no Chrome" }, async () => {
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
    // Resolves at the page's next dialog; fails if none opens.
    const nextDialog = () =>
      bounded(new Promise((resolve) => {
        const off = chrome.on((m) => m.sessionId === page && m.method === "Page.javascriptDialogOpening" && (off(), resolve(m.params)));
      }), 10_000, "no dialog opened");
    const rec = await record(transport, { url: `http://127.0.0.1:${site.port}/dialog.html`, emulate: true });
    assert.equal(rec.keyframe, true);
    // Asked from a task, so the evaluate itself returns before the dialog blocks the page.
    let opened = nextDialog();
    await chrome.evaluate(page, "setTimeout(ask), 0");
    assert.equal((await opened).message, "Sure?");
    // The recording knows it is open (a tick samples it; one opened and answered between two
    // ticks is never seen, natively too) ...
    await bounded(waitFor(async () => (await rec.status()).dialog?.message === "Sure?"), 10_000, "the recording never saw the dialog");
    // ... then the driver answers; the page goes on and the recording reads it again.
    await chrome.send("Page.handleJavaScriptDialog", { accept: false }, page);
    await bounded(waitFor(async () => (await rec.status()).dialog === null), 10_000, "the recording never saw the dialog close");
    await bounded(waitFor(async () => (await chrome.evaluate(page, "p.textContent")) === "no"), 10_000, "the page never went on");
    // Reads run one at a time: the second to complete from now began after the page answered.
    const after = (await rec.status()).reads.reads;
    await bounded(waitFor(async () => (await rec.status()).reads.reads >= after + 2), 10_000, "no read after the dialog closed");
    opened = nextDialog();
    await chrome.evaluate(page, "setTimeout(ask), 0");
    await opened;
    // Stop with the dialog open: it resolves (a blocked page is not waited on).
    const { bytes } = await bounded(rec.stop(), 15_000, "stop waited on the open dialog");
    const events = dcastEvents(bytes);
    const dialogs = events.filter(([, c, p]) => c === "mark" && p.name === "dialog").map(([t, , p]) => [t, p.data]);
    assert.deepEqual(dialogs.map(([, d]) => d), [
      { type: "confirm", message: "Sure?", default: "" },
      { closed: true, accept: false, text: "" },
      { type: "confirm", message: "Sure?", default: "" },
    ]);
    // The answer's effect was read between the close and the next open.
    const [closedAt, reopenedAt] = [dialogs[1][0], dialogs[2][0]];
    const between = JSON.stringify(events.filter(([t, c]) => t >= closedAt && t <= reopenedAt && c !== "mark"));
    assert.ok(between.includes('"no"'), "the page's state after the answer is recorded");
    await chrome.send("Page.handleJavaScriptDialog", { accept: true }, page);
  } finally {
    await end(chrome, site);
  }
});

// A read the page can't answer until the dialog closes must not keep the recording from it: the
// dialog here opens just before a state read is sent (which happens by chance on any page).
for (const answerDialogs of [false, true]) {
  test(`a JS dialog that opens during a read is reported and ${answerDialogs ? "answered" : "recorded"}`, { skip: !CHROME && "no Chrome" }, async () => {
    const site = await serve();
    const chrome = launchChromePipe();
    try {
      const { targetId } = await chrome.send("Target.createTarget", { url: "about:blank" });
      const { sessionId: page } = await chrome.send("Target.attachToTarget", { targetId, flatten: true });
      let armed = false;
      let held;
      const transport = {
        send: async (sessionId, method, params) => {
          if (armed && !sessionId && /^(DOM|DOMSnapshot|Runtime)\./.test(method)) {
            armed = false;
            held = method;
            const shown = new Promise((r) => chrome.on((m) => m.method === "Page.javascriptDialogOpening" && r()));
            await chrome.evaluate(page, "setTimeout(ask), 0");
            await shown;
          }
          return chrome.send(method, params, sessionId ?? page);
        },
        subscribe: (listener) => chrome.on((m) => m.sessionId && listener(m.method, m.params ?? {}, m.sessionId === page ? undefined : m.sessionId)),
      };
      const rec = await record(transport, { url: `http://127.0.0.1:${site.port}/dialog.html`, emulate: true, answerDialogs });
      armed = true;
      await bounded(waitFor(() => held), 10_000, "no read was sent");
      if (!answerDialogs) {
        await bounded(waitFor(async () => (await rec.status()).dialog?.message === "Sure?"), 5_000, `the recording never saw the dialog (${held} in flight)`);
        await chrome.send("Page.handleJavaScriptDialog", { accept: false }, page);
      }
      await bounded(waitFor(async () => (await chrome.evaluate(page, "p.textContent")) === "no"), 5_000, "the dialog was never answered");
      const after = (await rec.status()).reads.reads;
      await bounded(waitFor(async () => (await rec.status()).reads.reads >= after + 2), 10_000, "no read after the dialog closed");
      const { bytes, report } = await bounded(rec.stop(), 15_000, "stop never ended");
      assert.equal(report.selfCheck.ok, true, JSON.stringify(report.selfCheck));
      const events = dcastEvents(bytes);
      const marks = events.filter(([, c, p]) => c === "mark" && p.name === "dialog");
      assert.deepEqual(marks.map(([, , p]) => p.data), [{ type: "confirm", message: "Sure?", default: "" }, { closed: true, accept: false, text: "" }]);
      // What the page did with the answer is after it in the timeline.
      const no = events.find((e) => JSON.stringify(e[2]).includes('"no"'));
      assert.ok(no && events.indexOf(no) > events.indexOf(marks[1]), "the answer's effect is recorded after it");
    } finally {
      await end(chrome, site);
    }
  });
}

/** `p`, or a failure naming what never happened. */
function bounded(p, ms, what) {
  let timer;
  return Promise.race([p, new Promise((_, reject) => (timer = setTimeout(() => reject(new Error(what)), ms)))]).finally(() => clearTimeout(timer));
}

/** Resolves once `check()` is true (checked every 50 ms). */
async function waitFor(check) {
  while (!(await check())) await sleep(50);
}

/** The events of a `.dcast` (header, then the gzipped JSON document). */
function dcastEvents(bytes) {
  const b = Buffer.from(bytes);
  return JSON.parse(gunzipSync(b.subarray(16, 16 + b.readUInt32LE(8)))).events;
}
