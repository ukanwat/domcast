import {
  EXT_SOURCE_CONTENT,
  EXT_SOURCE_MAIN,
  type RuntimeMessage,
  type WindowBridgeMessage,
  type WindowCommandMessage,
} from "./messages";

declare global {
  interface Window {
    __domcastExtContentInstalled?: boolean;
  }
}

let activeRecordingId: string | null = null;
let activeEpoch = 0;
let baseOffsetMs = 0;

function sendToMain(cmd: WindowCommandMessage): void {
  window.postMessage(cmd, "*");
}

function safeSendRuntime(msg: RuntimeMessage): void {
  try {
    void chrome.runtime.sendMessage(msg).catch(() => {
      // SW may be unloading during navigation
    });
  } catch {
    // Ignore extension context invalidated on reload
  }
}

function installContentBridge(): void {
  if (window.__domcastExtContentInstalled) return;
  window.__domcastExtContentInstalled = true;

  window.addEventListener("message", (event) => {
    if (event.source !== window) return;
    const data = event.data as WindowBridgeMessage | undefined;
    if (!data || data.source !== EXT_SOURCE_MAIN) return;

    if (data.type === "events") {
      safeSendRuntime({
        type: "capture:events",
        recordingId: data.recordingId,
        epoch: data.epoch,
        baseOffsetMs,
        events: data.events,
      });
    } else if (data.type === "asset") {
      safeSendRuntime({
        type: "capture:asset",
        recordingId: data.recordingId,
        hint: data.hint,
      });
    } else if (data.type === "page-meta") {
      safeSendRuntime({
        type: "capture:page-meta",
        recordingId: data.recordingId,
        epoch: data.epoch,
        url: data.url,
        title: data.title,
        viewport: data.viewport,
        colorScheme: data.colorScheme,
      });
    }
  });

  chrome.runtime.onMessage.addListener((raw, _sender, sendResponse) => {
    const msg = raw as RuntimeMessage | undefined;
    if (!msg) return false;

    if (msg.type === "content:init") {
      activeRecordingId = msg.recordingId;
      activeEpoch = msg.epoch;
      baseOffsetMs = msg.baseOffsetMs;
      sendToMain({
        source: EXT_SOURCE_CONTENT,
        type: "start",
        recordingId: activeRecordingId,
        epoch: activeEpoch,
        trace: msg.trace,
      });
      sendResponse({ ok: true });
      return false;
    }

    if (msg.type === "content:stop") {
      sendToMain({
        source: EXT_SOURCE_CONTENT,
        type: "stop",
      });
      activeRecordingId = null;
      sendResponse({ ok: true });
      return false;
    }

    if (msg.type === "content:mark") {
      sendToMain({
        source: EXT_SOURCE_CONTENT,
        type: "mark",
        name: msg.name,
        label: msg.label,
        data: msg.data,
      });
      sendResponse({ ok: true });
      return false;
    }

    return false;
  });
}

installContentBridge();
