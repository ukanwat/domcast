import { processAssetHint, type AssetStoreAdapter } from "./assets";
import type {
  RecordingOptions,
  RecordingStatus,
  RuntimeMessage,
  SerializedAssetHint,
  StoredRecordingMeta,
} from "./messages";
import {
  appendEventBatch,
  getRecordingMeta,
  putAsset,
  saveRecordingMeta,
} from "./storage";
import type { DcastEvent } from "@domcast/player";

interface ActiveSession {
  recordingId: string;
  tabId: number;
  tabTitle: string;
  tabUrl: string;
  startedAt: number;
  epoch: number;
  seq: number;
  eventCount: number;
  assetCount: number;
  markerCount: number;
  lastEventT: number;
  options: RecordingOptions;
  audioActive: boolean;
  lastRecordingId: string | null;
}

const SESSION_KEY = "domcast_active_session_v1";
const LAST_RECORDING_KEY = "domcast_last_recording_v1";

let active: ActiveSession | null = null;
let lastRecordingId: string | null = null;
let lastError: string | null = null;
let currentMeta: StoredRecordingMeta | null = null;
let metaSaveTimer: ReturnType<typeof setTimeout> | null = null;
let rehydrated = false;

// In-memory URL dedup cache per recording (actual bytes live in IndexedDB)
const fetchedUrls = new Set<string>();

function makeRecordingId(): string {
  const rand = crypto.getRandomValues(new Uint32Array(2));
  return `rec_${Date.now().toString(36)}_${rand[0].toString(36)}${rand[1].toString(36)}`;
}

async function persistSession(): Promise<void> {
  if (active) {
    await chrome.storage.session.set({ [SESSION_KEY]: active });
  } else {
    await chrome.storage.session.remove(SESSION_KEY);
  }
  if (lastRecordingId) {
    await chrome.storage.local.set({ [LAST_RECORDING_KEY]: lastRecordingId });
  }
}

async function ensureRehydrated(): Promise<void> {
  if (rehydrated) return;
  rehydrated = true;
  try {
    const sess = await chrome.storage.session.get<{ [SESSION_KEY]?: ActiveSession }>(SESSION_KEY);
    if (sess[SESSION_KEY]) {
      active = sess[SESSION_KEY];
      currentMeta = await getRecordingMeta(active.recordingId);
      if (currentMeta) {
        for (const u of Object.keys(currentMeta.urlMap)) fetchedUrls.add(u);
      }
    }
    const local = await chrome.storage.local.get<{ [LAST_RECORDING_KEY]?: string }>(
      LAST_RECORDING_KEY,
    );
    if (local[LAST_RECORDING_KEY]) {
      lastRecordingId = local[LAST_RECORDING_KEY];
    }
  } catch {
    // Ignore storage unavailability
  }
}

function scheduleMetaFlush(): void {
  if (!currentMeta) return;
  if (metaSaveTimer !== null) return;
  metaSaveTimer = setTimeout(() => {
    metaSaveTimer = null;
    if (currentMeta) {
      void saveRecordingMeta(currentMeta);
    }
  }, 400);
}

async function flushMetaNow(): Promise<void> {
  if (metaSaveTimer !== null) {
    clearTimeout(metaSaveTimer);
    metaSaveTimer = null;
  }
  if (currentMeta) {
    await saveRecordingMeta(currentMeta);
  }
}

async function updateBadge(recording: boolean): Promise<void> {
  try {
    await chrome.action.setBadgeText({ text: recording ? "REC" : "" });
    if (recording) {
      await chrome.action.setBadgeBackgroundColor({ color: "#dc2626" });
    }
    await chrome.action.setTitle({
      title: recording ? "domcast — Recording active (click to control)" : "domcast",
    });
  } catch {
    // ignore
  }
}

async function hasAllUrlsPermission(): Promise<boolean> {
  try {
    return await chrome.permissions.contains({ origins: ["<all_urls>"] });
  } catch {
    return false;
  }
}

function isRecordableUrl(url: string | undefined): boolean {
  if (!url) return false;
  return url.startsWith("http://") || url.startsWith("https://");
}

async function injectIntoTab(
  tabId: number,
  recordingId: string,
  epoch: number,
  trace: boolean,
  baseOffsetMs: number,
): Promise<void> {
  await chrome.scripting.executeScript({
    target: { tabId, frameIds: [0] },
    world: "MAIN",
    files: ["capture-hook.iife.js", "page-bridge.js"],
  });
  await chrome.scripting.executeScript({
    target: { tabId, frameIds: [0] },
    world: "ISOLATED",
    files: ["content.js"],
  });
  await chrome.tabs.sendMessage(tabId, {
    type: "content:init",
    recordingId,
    epoch,
    trace,
    baseOffsetMs,
  } satisfies RuntimeMessage);
}

async function ensureOffscreenDocument(): Promise<void> {
  const offscreenUrl = chrome.runtime.getURL("offscreen.html");
  if (typeof chrome.runtime.getContexts === "function") {
    const existing = await chrome.runtime.getContexts({
      contextTypes: ["OFFSCREEN_DOCUMENT"],
      documentUrls: [offscreenUrl],
    });
    if (existing.length > 0) return;
  } else if (typeof chrome.offscreen.hasDocument === "function") {
    if (await chrome.offscreen.hasDocument()) return;
  }

  await chrome.offscreen.createDocument({
    url: "offscreen.html",
    reasons: ["USER_MEDIA", "AUDIO_PLAYBACK"],
    justification: "Capture optional microphone and tab Opus audio during DOM recording.",
  });
}

async function startAudioIfRequested(
  session: ActiveSession,
  opts: RecordingOptions,
): Promise<boolean> {
  if (!opts.mic && !opts.tabAudio) return false;

  let tabStreamId: string | undefined;
  if (opts.tabAudio) {
    try {
      tabStreamId = await chrome.tabCapture.getMediaStreamId({
        targetTabId: session.tabId,
      });
    } catch (err) {
      lastError = `Tab audio unavailable: ${err instanceof Error ? err.message : String(err)}`;
    }
  }

  if (!opts.mic && !tabStreamId) return false;

  try {
    await ensureOffscreenDocument();
    const res = await chrome.runtime.sendMessage<RuntimeMessage, { ok?: boolean; error?: string }>({
      type: "offscreen:start-audio",
      recordingId: session.recordingId,
      mic: opts.mic,
      tabStreamId,
      startMs: 0,
    });
    if (res?.ok) return true;
    if (res?.error) lastError = res.error;
    return false;
  } catch (err) {
    lastError = `Audio capture failed: ${err instanceof Error ? err.message : String(err)}`;
    return false;
  }
}

async function stopAudioIfActive(recordingId: string): Promise<void> {
  try {
    const res = await chrome.runtime.sendMessage<
      RuntimeMessage,
      { tracks?: Array<{ id: string; kind: "mic" | "tab"; mime: string; startMs: number }> }
    >({
      type: "offscreen:stop-audio",
      recordingId,
    });
    if (currentMeta && res?.tracks && res.tracks.length > 0) {
      currentMeta.audioKinds = res.tracks;
    }
  } catch {
    // Offscreen doc may not exist if audio wasn't enabled
  }
  try {
    await chrome.offscreen.closeDocument();
  } catch {
    // Ignore if already closed
  }
}

async function getStatus(): Promise<RecordingStatus> {
  await ensureRehydrated();
  const hostPermissionGranted = await hasAllUrlsPermission();
  if (!active) {
    let tabTitle = "";
    let tabUrl = "";
    try {
      const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
      tabTitle = tab?.title ?? "";
      tabUrl = tab?.url ?? "";
    } catch {
      // ignore
    }
    return {
      state: "idle",
      recordingId: null,
      tabId: null,
      tabTitle,
      tabUrl,
      startedAt: null,
      elapsedMs: 0,
      epoch: 0,
      eventCount: 0,
      assetCount: 0,
      markerCount: 0,
      options: { mic: false, tabAudio: false, trace: false },
      audioActive: false,
      hostPermissionGranted,
      lastRecordingId,
      error: lastError,
    };
  }

  return {
    state: "recording",
    recordingId: active.recordingId,
    tabId: active.tabId,
    tabTitle: active.tabTitle,
    tabUrl: active.tabUrl,
    startedAt: active.startedAt,
    elapsedMs: Math.max(0, Date.now() - active.startedAt),
    epoch: active.epoch,
    eventCount: active.eventCount,
    assetCount: active.assetCount,
    markerCount: active.markerCount,
    options: active.options,
    audioActive: active.audioActive,
    hostPermissionGranted,
    lastRecordingId,
    error: lastError,
  };
}

async function startRecording(options: RecordingOptions): Promise<RecordingStatus> {
  await ensureRehydrated();
  lastError = null;
  if (active) return getStatus();

  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  if (!tab || tab.id === undefined) {
    lastError = "No active tab found.";
    return getStatus();
  }
  if (!isRecordableUrl(tab.url)) {
    lastError = "Cannot record chrome:// or internal extension pages. Open an http(s) page.";
    return getStatus();
  }

  const recordingId = makeRecordingId();
  const startedAt = Date.now();
  fetchedUrls.clear();

  active = {
    recordingId,
    tabId: tab.id,
    tabTitle: tab.title || tab.url || "Untitled recording",
    tabUrl: tab.url || "",
    startedAt,
    epoch: 0,
    seq: 0,
    eventCount: 0,
    assetCount: 0,
    markerCount: 0,
    lastEventT: 0,
    options,
    audioActive: false,
    lastRecordingId,
  };

  currentMeta = {
    id: recordingId,
    createdAt: new Date(startedAt).toISOString(),
    title: active.tabTitle,
    url: active.tabUrl,
    viewport: { w: 1280, h: 720, dpr: 1 },
    colorScheme: "dark",
    durationMs: 0,
    startedAt,
    stoppedAt: null,
    trace: options.trace,
    pages: [{ t: 0, url: active.tabUrl, title: active.tabTitle, epoch: 0 }],
    markers: [],
    eventCount: 0,
    assetCount: 0,
    audioKinds: [],
    urlMap: {},
    fetchedStylesheets: {},
  };

  await saveRecordingMeta(currentMeta);
  await persistSession();

  try {
    await injectIntoTab(tab.id, recordingId, 0, options.trace, 0);
  } catch (err) {
    lastError = `Injection failed: ${err instanceof Error ? err.message : String(err)}`;
    active = null;
    currentMeta = null;
    await persistSession();
    return getStatus();
  }

  if (options.mic || options.tabAudio) {
    active.audioActive = await startAudioIfRequested(active, options);
    await persistSession();
  }

  await updateBadge(true);
  return getStatus();
}

async function openStudioTab(recordingId: string): Promise<void> {
  const url = chrome.runtime.getURL(`studio.html?id=${encodeURIComponent(recordingId)}`);
  await chrome.tabs.create({ url, active: true });
}

async function stopRecording(): Promise<{ recordingId: string | null }> {
  await ensureRehydrated();
  if (!active) return { recordingId: lastRecordingId };

  const session = active;
  active = null;

  try {
    await chrome.tabs.sendMessage(session.tabId, {
      type: "content:stop",
    } satisfies RuntimeMessage);
  } catch {
    // Tab may have navigated or closed
  }

  if (session.audioActive) {
    await stopAudioIfActive(session.recordingId);
  }

  const stoppedAt = Date.now();
  if (currentMeta && currentMeta.id === session.recordingId) {
    currentMeta.stoppedAt = stoppedAt;
    currentMeta.durationMs = Math.max(session.lastEventT, stoppedAt - session.startedAt);
    currentMeta.eventCount = session.eventCount;
    currentMeta.assetCount = session.assetCount;
    await flushMetaNow();
  }

  lastRecordingId = session.recordingId;
  await persistSession();
  await updateBadge(false);
  await openStudioTab(session.recordingId);
  return { recordingId: session.recordingId };
}

async function dropMarker(label?: string): Promise<RecordingStatus> {
  await ensureRehydrated();
  if (!active) return getStatus();

  const name = label?.trim() || `Marker ${active.markerCount + 1}`;
  active.markerCount++;
  const t = Math.max(active.lastEventT, Date.now() - active.startedAt);
  active.lastEventT = t;

  if (currentMeta) {
    currentMeta.markers.push({ t, name, label: name });
    scheduleMetaFlush();
  }

  try {
    await chrome.tabs.sendMessage(active.tabId, {
      type: "content:mark",
      name,
      label: name,
    } satisfies RuntimeMessage);
  } catch {
    // Fallback: record marker directly even if tab is mid-navigation
    const ev: DcastEvent = [t, "mark", { name, label: name }];
    await appendEventBatch({
      recordingId: active.recordingId,
      epoch: active.epoch,
      seq: active.seq++,
      events: [ev],
    });
    active.eventCount++;
  }

  await persistSession();
  return getStatus();
}

function makeAssetAdapter(recordingId: string): AssetStoreAdapter {
  return {
    async putAsset(asset) {
      return putAsset(recordingId, asset);
    },
    hasFetchedUrl(url) {
      return fetchedUrls.has(url);
    },
    recordUrlHash(url, hash) {
      fetchedUrls.add(url);
      if (currentMeta && currentMeta.id === recordingId) {
        currentMeta.urlMap[url] = hash;
        scheduleMetaFlush();
      }
    },
    recordStylesheet(url, css) {
      if (currentMeta && currentMeta.id === recordingId) {
        currentMeta.fetchedStylesheets[url] = css;
        scheduleMetaFlush();
      }
    },
  };
}

async function handleAsset(recordingId: string, hint: SerializedAssetHint): Promise<void> {
  await ensureRehydrated();
  if (!active || active.recordingId !== recordingId) return;
  const adapter = makeAssetAdapter(recordingId);
  const res = await processAssetHint(hint, adapter);
  if (res.isNew && active && active.recordingId === recordingId) {
    active.assetCount++;
    if (currentMeta) currentMeta.assetCount = active.assetCount;
    scheduleMetaFlush();
  }
}

async function handleEvents(
  recordingId: string,
  epoch: number,
  baseOffsetMs: number,
  events: DcastEvent[],
): Promise<void> {
  if (!events.length) return;
  await ensureRehydrated();
  const isActiveMatch = active && active.recordingId === recordingId;
  const lastT = isActiveMatch ? active!.lastEventT : 0;

  let maxT = lastT;
  const shifted: DcastEvent[] = events.map((ev) => {
    const rawT = Math.max(0, Math.round(ev[0] + baseOffsetMs));
    const monoT = rawT < maxT ? maxT : rawT;
    maxT = monoT;
    return [monoT, ev[1], ev[2]] as DcastEvent;
  });

  const seq = isActiveMatch ? active!.seq++ : Date.now();
  await appendEventBatch({
    recordingId,
    epoch,
    seq,
    events: shifted,
  });

  if (isActiveMatch && active) {
    active.eventCount += shifted.length;
    active.lastEventT = maxT;
    if (currentMeta && currentMeta.id === recordingId) {
      currentMeta.eventCount = active.eventCount;
      currentMeta.durationMs = Math.max(currentMeta.durationMs, maxT);
      scheduleMetaFlush();
    }
    void persistSession();
  }
}

// Multi-page & full-reload continuity
chrome.webNavigation.onCommitted.addListener((details) => {
  if (details.frameId !== 0) return;
  void (async () => {
    await ensureRehydrated();
    if (!active || details.tabId !== active.tabId) return;
    if (!isRecordableUrl(details.url)) return;

    // Ignore initial navigation event for epoch 0 if committed right at start
    const isSameInitialPage =
      active.epoch === 0 &&
      active.eventCount === 0 &&
      details.url === active.tabUrl &&
      Date.now() - active.startedAt < 1500;
    if (isSameInitialPage) return;

    const nextEpoch = active.epoch + 1;
    const baseOffsetMs = Math.max(active.lastEventT + 1, Date.now() - active.startedAt);
    active.epoch = nextEpoch;
    active.tabUrl = details.url;
    active.lastEventT = baseOffsetMs;

    const navEvent: DcastEvent = [
      baseOffsetMs,
      "nav",
      { epoch: nextEpoch, url: details.url, title: "", kind: "load" },
    ];
    await appendEventBatch({
      recordingId: active.recordingId,
      epoch: nextEpoch,
      seq: active.seq++,
      events: [navEvent],
    });
    active.eventCount++;

    if (currentMeta && currentMeta.id === active.recordingId) {
      currentMeta.pages.push({
        t: baseOffsetMs,
        url: details.url,
        title: "",
        epoch: nextEpoch,
      });
      scheduleMetaFlush();
    }
    await persistSession();

    // Retry briefly if page document is not yet ready for scripting
    for (let attempt = 0; attempt < 3; attempt++) {
      try {
        await injectIntoTab(
          active.tabId,
          active.recordingId,
          nextEpoch,
          active.options.trace,
          baseOffsetMs,
        );
        return;
      } catch {
        await new Promise((r) => setTimeout(r, 150 * (attempt + 1)));
      }
    }
  })();
});

// Cleanly stop if user closes the recorded tab
chrome.tabs.onRemoved.addListener((tabId) => {
  void (async () => {
    await ensureRehydrated();
    if (active && active.tabId === tabId) {
      await stopRecording();
    }
  })();
});

chrome.runtime.onMessage.addListener((raw, _sender, sendResponse) => {
  const msg = raw as RuntimeMessage | undefined;
  if (!msg) return false;

  // Messages targeted specifically at the offscreen document are handled there
  if (msg.type.startsWith("offscreen:")) {
    return false;
  }

  void (async () => {
    switch (msg.type) {
      case "popup:get-status":
        sendResponse(await getStatus());
        return;
      case "popup:start":
        sendResponse(await startRecording(msg.options));
        return;
      case "popup:stop":
        sendResponse(await stopRecording());
        return;
      case "popup:mark":
        sendResponse(await dropMarker(msg.label));
        return;
      case "popup:open-studio": {
        await ensureRehydrated();
        const id = msg.recordingId || lastRecordingId;
        if (id) await openStudioTab(id);
        sendResponse({ ok: Boolean(id) });
        return;
      }
      case "popup:request-host-perm": {
        // Note: permission requests work best directly inside popup gesture handler
        sendResponse({ ok: await hasAllUrlsPermission() });
        return;
      }
      case "capture:events":
        await handleEvents(msg.recordingId, msg.epoch, msg.baseOffsetMs, msg.events);
        sendResponse({ ok: true });
        return;
      case "capture:asset":
        await handleAsset(msg.recordingId, msg.hint);
        sendResponse({ ok: true });
        return;
      case "capture:page-meta": {
        await ensureRehydrated();
        if (currentMeta && currentMeta.id === msg.recordingId) {
          if (msg.epoch === 0) {
            currentMeta.title = msg.title || currentMeta.title;
            currentMeta.url = msg.url || currentMeta.url;
            currentMeta.viewport = msg.viewport;
            currentMeta.colorScheme = msg.colorScheme;
          }
          const page = currentMeta.pages.find((p) => p.epoch === msg.epoch);
          if (page) {
            page.url = msg.url;
            page.title = msg.title;
          }
          if (active && active.recordingId === msg.recordingId) {
            active.tabTitle = msg.title || active.tabTitle;
            active.tabUrl = msg.url || active.tabUrl;
          }
          scheduleMetaFlush();
        }
        sendResponse({ ok: true });
        return;
      }
      default:
        sendResponse({ ok: false });
    }
  })();

  return true;
});

chrome.runtime.onInstalled.addListener(() => {
  void updateBadge(false);
});
