import type { AssetHint, CaptureController, DcastEvent } from "@domcast/capture";
import {
  EXT_SOURCE_CONTENT,
  EXT_SOURCE_MAIN,
  type SerializedAssetHint,
  type WindowBridgeMessage,
  type WindowCommandMessage,
} from "./messages";

interface CaptureGlobal {
  createCapture: (opts: {
    epoch?: number;
    trace?: boolean;
    bridge?: boolean;
    canvasFps?: number;
    keyframeIntervalMs?: number;
    keyframeMutationThreshold?: number;
    onEvent?: (event: DcastEvent) => void;
    onAsset?: (hint: AssetHint) => string | void;
  }) => CaptureController;
}

declare global {
  interface Window {
    __domcastCapture?: CaptureGlobal;
    __domcastExtBridgeInstalled?: boolean;
    __domcastExtController?: CaptureController | null;
    __domcastExtRecordingId?: string | null;
    __domcastExtEpoch?: number;
  }
}

function uint8ToBase64(bytes: Uint8Array): string {
  const CHUNK = 0x8000;
  let binary = "";
  for (let i = 0; i < bytes.length; i += CHUNK) {
    const slice = bytes.subarray(i, Math.min(i + CHUNK, bytes.length));
    binary += String.fromCharCode(...slice);
  }
  return btoa(binary);
}

function post(msg: WindowBridgeMessage): void {
  window.postMessage(msg, "*");
}

function install(): void {
  if (window.__domcastExtBridgeInstalled) return;
  window.__domcastExtBridgeInstalled = true;

  let pendingEvents: DcastEvent[] = [];
  let flushTimer: number | null = null;
  const seenAssetUrls = new Set<string>();

  const flushEvents = () => {
    if (flushTimer !== null) {
      window.clearTimeout(flushTimer);
      flushTimer = null;
    }
    const recId = window.__domcastExtRecordingId;
    if (!recId || pendingEvents.length === 0) {
      pendingEvents = [];
      return;
    }
    const batch = pendingEvents;
    pendingEvents = [];
    post({
      source: EXT_SOURCE_MAIN,
      type: "events",
      recordingId: recId,
      epoch: window.__domcastExtEpoch ?? 0,
      events: batch,
    });
  };

  const scheduleFlush = () => {
    if (flushTimer !== null) return;
    flushTimer = window.setTimeout(flushEvents, 200);
  };

  const startCapture = (recordingId: string, epoch: number, trace: boolean) => {
    const captureLib = window.__domcastCapture;
    if (!captureLib || typeof captureLib.createCapture !== "function") return;

    // Stop any previous controller on this page cleanly
    if (window.__domcastExtController) {
      try {
        window.__domcastExtController.stop();
      } catch {
        // ignore
      }
      window.__domcastExtController = null;
    }

    window.__domcastExtRecordingId = recordingId;
    window.__domcastExtEpoch = epoch;
    seenAssetUrls.clear();
    pendingEvents = [];

    const controller = captureLib.createCapture({
      epoch,
      trace,
      bridge: false,
      canvasFps: 5,
      keyframeIntervalMs: 5000,
      keyframeMutationThreshold: 500,
      onEvent(event) {
        pendingEvents.push(event);
        if (event[1] === "kf" || event[1] === "nav" || event[1] === "mark" || pendingEvents.length >= 64) {
          flushEvents();
        } else {
          scheduleFlush();
        }
      },
      onAsset(hint) {
        // Deduplicate non-binary URLs inside the page bridge to avoid spamming SW IPC
        if (!hint.bytes && !hint.dataUrl) {
          if (seenAssetUrls.has(hint.url)) return;
          seenAssetUrls.add(hint.url);
        }
        const serialized: SerializedAssetHint = {
          url: hint.url,
          kind: hint.kind,
          baseUrl: hint.baseUrl ?? document.baseURI,
          mime: hint.mime,
          width: hint.width,
          height: hint.height,
        };
        if (hint.bytes && hint.bytes.byteLength > 0) {
          serialized.bytesBase64 = uint8ToBase64(hint.bytes);
        } else if (hint.dataUrl) {
          serialized.dataUrl = hint.dataUrl;
        }
        post({
          source: EXT_SOURCE_MAIN,
          type: "asset",
          recordingId,
          hint: serialized,
        });
      },
    });

    window.__domcastExtController = controller;
    controller.start();

    post({
      source: EXT_SOURCE_MAIN,
      type: "page-meta",
      recordingId,
      epoch,
      url: location.href,
      title: document.title || location.hostname,
      viewport: {
        w: window.innerWidth || document.documentElement.clientWidth || 1280,
        h: window.innerHeight || document.documentElement.clientHeight || 720,
        dpr: window.devicePixelRatio || 1,
      },
      colorScheme:
        window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches
          ? "dark"
          : "light",
    });

    post({
      source: EXT_SOURCE_MAIN,
      type: "ready",
      recordingId,
      epoch,
    });
  };

  const stopCapture = () => {
    const controller = window.__domcastExtController;
    if (controller) {
      try {
        controller.flush();
        controller.stop();
      } catch {
        // ignore
      }
      window.__domcastExtController = null;
    }
    flushEvents();
    window.__domcastExtRecordingId = null;
  };

  window.addEventListener("message", (event) => {
    if (event.source !== window) return;
    const data = event.data as WindowCommandMessage | undefined;
    if (!data || data.source !== EXT_SOURCE_CONTENT) return;

    if (data.type === "start") {
      startCapture(data.recordingId, data.epoch, data.trace);
    } else if (data.type === "stop") {
      stopCapture();
    } else if (data.type === "mark") {
      const controller = window.__domcastExtController;
      if (controller) {
        controller.mark(data.name, data.data, { label: data.label });
        flushEvents();
      }
    }
  });

  // Flush buffered events before full-page unload / navigation so multi-page recordings stay complete
  window.addEventListener("pagehide", () => {
    const controller = window.__domcastExtController;
    if (controller) {
      try {
        controller.flush();
      } catch {
        // ignore
      }
    }
    flushEvents();
  });
}

install();
