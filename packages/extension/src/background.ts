// The extension is a thin shell around domcast's CDP engine (the recorder `domcast rec` uses,
// compiled to WebAssembly): chrome.debugger is the transport, the engine reads the page's
// state, the finished .dcast is downloaded and opened in the editor. Nothing runs in the page
// except the engine's isolated-world interaction reporter.

import { init, record, type Recording, type StopReport } from "@domcast/engine";
import { putRecording } from "../../editor/src/store";
import { debuggerTransport } from "./debugger-transport";

export type Status =
  | { state: "idle"; last?: { id: string; name: string; bytes: number; report: StopReport } ; error?: string }
  | { state: "starting" | "recording" | "stopping"; tabId: number; url: string; startedAt: number };

interface Active {
  tabId: number;
  url: string;
  startedAt: number;
  recording?: Recording;
  transport: ReturnType<typeof debuggerTransport>;
}

let active: Active | null = null;
let status: Status = { state: "idle" };

function setStatus(s: Status): void {
  status = s;
  void chrome.action.setBadgeText({ text: s.state === "recording" ? "REC" : "" });
  void chrome.action.setBadgeBackgroundColor({ color: "#ef4444" });
}

async function start(tabId: number, opts: { trace?: boolean } = {}): Promise<Status> {
  if (active) throw new Error("already recording");
  const tab = await chrome.tabs.get(tabId);
  await init(chrome.runtime.getURL("engine_bg.wasm"));
  await chrome.debugger.attach({ tabId }, "1.3");
  const transport = debuggerTransport(tabId, (reason) => {
    // The user closed the tab or cancelled the debugging infobar: keep what was recorded.
    if (active?.tabId === tabId && status.state === "recording") void stop(`detached: ${reason}`);
  });
  active = { tabId, url: tab.url ?? "", startedAt: Date.now(), transport };
  setStatus({ state: "starting", tabId, url: active.url, startedAt: active.startedAt });
  try {
    active.recording = await record(transport, { trace: opts.trace ?? false });
  } catch (e) {
    await teardown();
    setStatus({ state: "idle", error: String(e) });
    throw e;
  }
  setStatus({ state: "recording", tabId, url: active.url, startedAt: active.startedAt });
  return status;
}

async function teardown(): Promise<void> {
  if (!active) return;
  const { tabId, transport } = active;
  active = null;
  transport.close();
  await chrome.debugger.detach({ tabId }).catch(() => {});
}

async function stop(reason?: string, { openEditor = true } = {}): Promise<Status> {
  const a = active;
  if (!a?.recording || status.state !== "recording") throw new Error("not recording");
  setStatus({ state: "stopping", tabId: a.tabId, url: a.url, startedAt: a.startedAt });
  let out: { bytes: Uint8Array; report: StopReport };
  try {
    out = await a.recording.stop();
  } catch (e) {
    await teardown();
    setStatus({ state: "idle", error: String(e) });
    throw e;
  }
  await teardown();
  const id = new Date(a.startedAt).toISOString().replace(/[:.]/g, "-");
  const name = `domcast-${id}.dcast`;
  await putRecording({ id, name, createdAt: a.startedAt, bytes: out.bytes });
  await chrome.downloads.download({ url: dataUrl(out.bytes), filename: name, saveAs: false });
  if (openEditor) await chrome.tabs.create({ url: chrome.runtime.getURL(`editor.html?id=${encodeURIComponent(id)}`) });
  setStatus({ state: "idle", last: { id, name, bytes: out.bytes.length, report: out.report }, error: reason });
  return status;
}

/** Service workers have no URL.createObjectURL: download through a data: URL. */
function dataUrl(bytes: Uint8Array): string {
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return `data:application/octet-stream;base64,${btoa(bin)}`;
}

export type Message =
  | { type: "start"; tabId: number; trace?: boolean }
  | { type: "stop" }
  | { type: "mark"; label?: string }
  | { type: "status" };

async function handle(msg: Message): Promise<unknown> {
  switch (msg.type) {
    case "start":
      return start(msg.tabId, { trace: msg.trace });
    case "stop":
      return stop();
    case "mark": {
      if (!active?.recording) throw new Error("not recording");
      return active.recording.mark("mark", { label: msg.label });
    }
    case "status":
      return status;
  }
}

chrome.runtime.onMessage.addListener((msg, _sender, reply) => {
  handle(msg as Message).then(
    (value) => reply({ ok: true, value }),
    (e) => reply({ ok: false, error: e instanceof Error ? e.message : String(e) }),
  );
  return true;
});

// Programmatic control (tests, automation through the service worker).
(globalThis as any).domcast = { start, stop, status: () => status };
