import {
  createPlayer,
  decodeDcastBuffer,
  type DcastDocument,
  type DcastMeta,
  type DomcastPlayer,
} from "@domcast/player";
import { concatBytes, sha256Short } from "./assets";
import {
  assembleStandaloneHtml,
  packDcast,
  trimDcastDocument,
  type RawAssetInput,
  type RawAudioInput,
} from "./packer";
import {
  applyRedactionRules,
  autoRedactPii,
  buildStableSelector,
  scanPii,
  type PiiFinding,
  type RedactAction,
  type RedactionRule,
} from "./redact";
import type { StoredRecordingMeta } from "./messages";
import {
  getAllEvents,
  getAssets,
  getAudioChunks,
  getRecordingMeta,
  listRecordings,
} from "./storage";

const SPEEDS = [0.5, 1, 1.5, 2];

const recTitleEl = document.getElementById("rec-title") as HTMLHeadingElement;
const recSubtitleEl = document.getElementById("rec-subtitle") as HTMLDivElement;
const statusToast = document.getElementById("status-toast") as HTMLSpanElement;
const btnExportDcast = document.getElementById("btn-export-dcast") as HTMLButtonElement;
const btnExportHtml = document.getElementById("btn-export-html") as HTMLButtonElement;

const emptyState = document.getElementById("empty-state") as HTMLDivElement;
const emptyMsg = document.getElementById("empty-msg") as HTMLParagraphElement;
const recordingList = document.getElementById("recording-list") as HTMLDivElement;

const workspace = document.getElementById("workspace") as HTMLDivElement;
const stageEl = document.getElementById("player-stage") as HTMLDivElement;
const pickerOverlay = document.getElementById("picker-overlay") as HTMLDivElement;
const popover = document.getElementById("redact-popover") as HTMLDivElement;
const popoverSelector = document.getElementById("popover-selector") as HTMLDivElement;
const actRedact = document.getElementById("act-redact") as HTMLButtonElement;
const actBlur = document.getElementById("act-blur") as HTMLButtonElement;
const actRemove = document.getElementById("act-remove") as HTMLButtonElement;
const actCancel = document.getElementById("act-cancel") as HTMLButtonElement;

const btnPlay = document.getElementById("btn-play") as HTMLButtonElement;
const iconPlay = document.getElementById("icon-play") as unknown as SVGSVGElement;
const timeReadout = document.getElementById("time-readout") as HTMLSpanElement;
const scrubber = document.getElementById("scrubber") as HTMLInputElement;
const trimHighlight = document.getElementById("trim-highlight") as HTMLDivElement;
const tickLayer = document.getElementById("tick-layer") as HTMLDivElement;
const btnSpeed = document.getElementById("btn-speed") as HTMLButtonElement;
const btnCopyMode = document.getElementById("btn-copy-mode") as HTMLButtonElement;

const btnRedactMode = document.getElementById("btn-redact-mode") as HTMLButtonElement;
const ruleCountEl = document.getElementById("rule-count") as HTMLSpanElement;
const btnScanPii = document.getElementById("btn-scan-pii") as HTMLButtonElement;
const piiSummaryEl = document.getElementById("pii-summary") as HTMLDivElement;
const btnRedactPii = document.getElementById("btn-redact-pii") as HTMLButtonElement;
const rulesList = document.getElementById("rules-list") as HTMLDivElement;
const btnClearRules = document.getElementById("btn-clear-rules") as HTMLButtonElement;

const trimStartInput = document.getElementById("trim-start") as HTMLInputElement;
const trimEndInput = document.getElementById("trim-end") as HTMLInputElement;
const btnResetTrim = document.getElementById("btn-reset-trim") as HTMLButtonElement;
const btnSetIn = document.getElementById("btn-set-in") as HTMLButtonElement;
const btnSetOut = document.getElementById("btn-set-out") as HTMLButtonElement;

const markersList = document.getElementById("markers-list") as HTMLDivElement;

let rawMeta: StoredRecordingMeta | null = null;
let rawAssets: RawAssetInput[] = [];
let rawAudio: RawAudioInput[] = [];
let baseDoc: DcastDocument | null = null;
let workingDoc: DcastDocument | null = null;
let currentBytes: Uint8Array | null = null;

let player: DomcastPlayer | null = null;
let playing = false;
let copyMode = false;
let redactMode = false;
let speedIdx = 1;
let currentMs = 0;
let durationMs = 0;
let trimStartMs = 0;
let trimEndMs = 0;
let autoPiiApplied = false;
let rules: RedactionRule[] = [];
let pendingTarget: { selector: string; nodeId?: number; label: string } | null = null;
let activeIframeDoc: Document | null = null;
let toastTimer: number | null = null;
let cachedPlayerMinJs: string | null = null;

function fmtTime(ms: number): string {
  const safe = Math.max(0, ms);
  const tenths = Math.floor(safe / 100) % 10;
  const totalSec = Math.floor(safe / 1000);
  const sec = totalSec % 60;
  const min = Math.floor(totalSec / 60);
  return `${min}:${String(sec).padStart(2, "0")}.${tenths}`;
}

function showToast(msg: string): void {
  statusToast.textContent = msg;
  statusToast.hidden = false;
  if (toastTimer !== null) window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => {
    statusToast.hidden = true;
  }, 2800);
}

function safeSlug(title: string): string {
  return (title || "recording")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-|-$/g, "")
    .slice(0, 48) || "recording";
}

function triggerDownload(bytes: Uint8Array | string, filename: string, mime: string): void {
  const blob =
    typeof bytes === "string"
      ? new Blob([bytes], { type: mime })
      : new Blob([bytes as BlobPart], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

function buildDcastMeta(meta: StoredRecordingMeta): DcastMeta {
  return {
    createdAt: meta.createdAt,
    generator: "domcast-extension/1.0.0",
    title: meta.title,
    url: meta.url,
    viewport: meta.viewport,
    colorScheme: meta.colorScheme,
    durationMs: meta.durationMs,
    pages: meta.pages,
    ...(meta.markers.length > 0 ? { markers: meta.markers } : {}),
  };
}

function computeWorkingDoc(): DcastDocument {
  if (!baseDoc) throw new Error("Recording not loaded");
  let doc = baseDoc;
  if (autoPiiApplied) {
    doc = autoRedactPii(doc).doc;
  }
  if (rules.length > 0) {
    doc = applyRedactionRules(doc, rules).doc;
  }
  return doc;
}

async function packExportBytes(applyTrim: boolean): Promise<{ bytes: Uint8Array; doc: DcastDocument }> {
  if (!rawMeta) throw new Error("No recording loaded");
  let doc = computeWorkingDoc();
  if (applyTrim && (trimStartMs > 0 || trimEndMs < durationMs)) {
    doc = trimDcastDocument(doc, trimStartMs, trimEndMs);
  }
  const bytes = await packDcast({
    meta: doc.meta,
    events: doc.events,
    assets: rawAssets,
    audio: rawAudio,
    urlMap: rawMeta.urlMap,
    fetchedStylesheets: rawMeta.fetchedStylesheets,
    trace: rawMeta.trace,
  });
  return { bytes, doc };
}

function updateTrimHighlight(): void {
  const total = Math.max(1, durationMs);
  const left = Math.max(0, Math.min(100, (trimStartMs / total) * 100));
  const right = Math.max(left, Math.min(100, (trimEndMs / total) * 100));
  trimHighlight.style.left = `${left}%`;
  trimHighlight.style.width = `${right - left}%`;
}

function renderTicks(doc: DcastDocument): void {
  tickLayer.innerHTML = "";
  const total = Math.max(1, durationMs);
  for (const [t, code, payload] of doc.events) {
    if (code === "ptr" && payload.k === "c") {
      const el = document.createElement("span");
      el.className = "tick tick-click";
      el.style.left = `${Math.min(100, (t / total) * 100)}%`;
      el.title = `Click at ${fmtTime(t)}`;
      tickLayer.appendChild(el);
    } else if (code === "mark") {
      const el = document.createElement("span");
      el.className = "tick tick-mark";
      el.style.left = `${Math.min(100, (t / total) * 100)}%`;
      el.title = payload.label || payload.name;
      tickLayer.appendChild(el);
    }
  }
}

function renderMarkersAndPages(doc: DcastDocument): void {
  markersList.innerHTML = "";
  const items: Array<{ t: number; label: string }> = [];
  for (const p of doc.meta.pages) {
    items.push({ t: p.t, label: `Page: ${p.title || p.url}` });
  }
  for (const [t, code, payload] of doc.events) {
    if (code === "mark") {
      items.push({ t, label: `Mark: ${payload.label || payload.name}` });
    }
  }
  items.sort((a, b) => a.t - b.t);

  if (items.length === 0) {
    const empty = document.createElement("div");
    empty.className = "muted";
    empty.style.fontSize = "12px";
    empty.textContent = "No markers recorded.";
    markersList.appendChild(empty);
    return;
  }

  for (const item of items) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "jump-item";
    const time = document.createElement("span");
    time.className = "jump-time";
    time.textContent = fmtTime(item.t);
    const label = document.createElement("span");
    label.className = "jump-label";
    label.textContent = item.label;
    btn.append(time, label);
    btn.addEventListener("click", () => {
      if (player) void player.seek(item.t);
    });
    markersList.appendChild(btn);
  }
}

function renderRules(): void {
  ruleCountEl.textContent = String(rules.length + (autoPiiApplied ? 1 : 0));
  rulesList.innerHTML = "";
  btnClearRules.hidden = rules.length === 0 && !autoPiiApplied;

  if (autoPiiApplied) {
    const row = document.createElement("div");
    row.className = "rule-item";
    row.innerHTML = `<div class="rule-info"><span class="rule-kind">Auto PII Redact</span><span class="rule-sel">emails, JWTs, API keys, cards</span></div>`;
    const del = document.createElement("button");
    del.type = "button";
    del.className = "rule-del";
    del.textContent = "×";
    del.setAttribute("aria-label", "Remove auto PII redaction");
    del.addEventListener("click", () => {
      autoPiiApplied = false;
      void rebuildAndReloadPlayer();
    });
    row.appendChild(del);
    rulesList.appendChild(row);
  }

  for (const rule of rules) {
    const row = document.createElement("div");
    row.className = "rule-item";
    const info = document.createElement("div");
    info.className = "rule-info";
    const kind = document.createElement("span");
    kind.className = "rule-kind";
    kind.textContent = rule.action;
    const sel = document.createElement("span");
    sel.className = "rule-sel";
    sel.textContent = rule.label || rule.selector || `node #${rule.nodeId}`;
    info.append(kind, sel);

    const del = document.createElement("button");
    del.type = "button";
    del.className = "rule-del";
    del.textContent = "×";
    del.setAttribute("aria-label", `Remove ${rule.action} rule`);
    del.addEventListener("click", () => {
      rules = rules.filter((r) => r.id !== rule.id);
      void rebuildAndReloadPlayer();
    });
    row.append(info, del);
    rulesList.appendChild(row);
  }
}

function detachIframePickerListeners(): void {
  if (!activeIframeDoc) return;
  activeIframeDoc.removeEventListener("mousemove", handleIframeMove, true);
  activeIframeDoc.removeEventListener("click", handleIframeClick, true);
  activeIframeDoc = null;
}

function attachIframePickerListeners(doc: Document): void {
  if (activeIframeDoc === doc) return;
  detachIframePickerListeners();
  activeIframeDoc = doc;
  doc.addEventListener("mousemove", handleIframeMove, true);
  doc.addEventListener("click", handleIframeClick, true);
}

function positionOverlayForEl(el: Element): void {
  const iframe = stageEl.querySelector("iframe");
  if (!iframe) return;
  const wrapRect = stageEl.parentElement!.getBoundingClientRect();
  const iframeRect = iframe.getBoundingClientRect();
  const elRect = el.getBoundingClientRect();

  const scaleX = iframeRect.width / (iframe.offsetWidth || 1);
  const scaleY = iframeRect.height / (iframe.offsetHeight || 1);

  const left = iframeRect.left - wrapRect.left + elRect.left * scaleX;
  const top = iframeRect.top - wrapRect.top + elRect.top * scaleY;
  const width = Math.max(4, elRect.width * scaleX);
  const height = Math.max(4, elRect.height * scaleY);

  pickerOverlay.style.left = `${left}px`;
  pickerOverlay.style.top = `${top}px`;
  pickerOverlay.style.width = `${width}px`;
  pickerOverlay.style.height = `${height}px`;
  pickerOverlay.hidden = false;
}

function handleIframeMove(e: MouseEvent): void {
  if (!redactMode) return;
  const target = e.target;
  if (!(target instanceof Element)) return;
  const tag = target.tagName.toLowerCase();
  if (tag === "html" || tag === "body") {
    pickerOverlay.hidden = true;
    return;
  }
  positionOverlayForEl(target);
}

function handleIframeClick(e: MouseEvent): void {
  if (!redactMode) return;
  e.preventDefault();
  e.stopPropagation();
  const target = e.target;
  if (!(target instanceof Element)) return;
  const tag = target.tagName.toLowerCase();
  if (tag === "html" || tag === "body") return;

  const selector = buildStableSelector(target);
  const label = (target.textContent || "").replace(/\s+/g, " ").trim().slice(0, 32) || selector;
  pendingTarget = { selector, label };
  popoverSelector.textContent = selector;

  const wrapRect = stageEl.parentElement!.getBoundingClientRect();
  const overlayRect = pickerOverlay.getBoundingClientRect();
  const popLeft = Math.min(
    wrapRect.width - 260,
    Math.max(12, overlayRect.left - wrapRect.left),
  );
  const popTop = Math.min(
    wrapRect.height - 110,
    Math.max(12, overlayRect.bottom - wrapRect.top + 8),
  );
  popover.style.left = `${popLeft}px`;
  popover.style.top = `${popTop}px`;
  popover.hidden = false;
}

function setRedactMode(enabled: boolean): void {
  redactMode = enabled;
  btnRedactMode.setAttribute("aria-pressed", String(enabled));
  if (enabled && player && playing) player.pause();
  if (!enabled) {
    pickerOverlay.hidden = true;
    popover.hidden = true;
    pendingTarget = null;
  }
}

async function applyChosenAction(action: RedactAction): Promise<void> {
  if (!pendingTarget) return;
  rules.push({
    id: `r_${Date.now().toString(36)}_${rules.length}`,
    action,
    selector: pendingTarget.selector,
    label: pendingTarget.selector,
  });
  pendingTarget = null;
  popover.hidden = true;
  pickerOverlay.hidden = true;
  await rebuildAndReloadPlayer();
  showToast(`Applied retroactive ${action}`);
}

async function mountPlayer(bytes: Uint8Array, seekToMs: number): Promise<void> {
  detachIframePickerListeners();
  if (player) {
    player.destroy();
    player = null;
  }
  stageEl.innerHTML = "";

  player = await createPlayer(stageEl, {
    src: bytes,
    fit: "contain",
    copyMode,
    rate: SPEEDS[speedIdx],
  });

  player.onFrame((_ms, ctx) => {
    attachIframePickerListeners(ctx.doc);
  });

  player.on("time", ({ ms, durationMs: dur }) => {
    currentMs = ms;
    durationMs = dur;
    scrubber.max = String(dur);
    scrubber.value = String(Math.round(ms));
    timeReadout.textContent = `${fmtTime(ms)} / ${fmtTime(dur)}`;
  });

  player.on("state", ({ playing: isPlaying, rate, copyMode: cm }) => {
    playing = isPlaying;
    copyMode = cm;
    btnCopyMode.setAttribute("aria-pressed", String(cm));
    btnSpeed.textContent = `${rate}×`;
    btnPlay.setAttribute("aria-label", isPlaying ? "Pause" : "Play");
    iconPlay.innerHTML = isPlaying
      ? `<path d="M3.5 2.5h3v11h-3zm6 0h3v11h-3z"/>`
      : `<path d="M4 2.5l9 5.5-9 5.5z"/>`;
  });

  await player.seek(Math.min(seekToMs, durationMs));
  btnPlay.disabled = false;
  btnExportDcast.disabled = false;
  btnExportHtml.disabled = false;
}

async function rebuildAndReloadPlayer(): Promise<void> {
  if (!rawMeta || !baseDoc) return;
  const resumeAt = currentMs;
  const packed = await packExportBytes(false);
  workingDoc = packed.doc;
  currentBytes = packed.bytes;
  renderRules();
  renderTicks(workingDoc);
  await mountPlayer(currentBytes, resumeAt);
}

function summarizeFindings(findings: PiiFinding[]): string {
  const counts: Record<string, number> = {};
  for (const f of findings) {
    counts[f.kind] = (counts[f.kind] ?? 0) + 1;
  }
  const labels: Record<string, string> = {
    email: "email",
    jwt: "JWT",
    api_key: "API key",
    credit_card: "card",
  };
  return Object.entries(counts)
    .map(([k, v]) => `${v} ${labels[k] ?? k}${v > 1 ? "s" : ""}`)
    .join(", ");
}

async function loadRecording(recordingId: string): Promise<void> {
  const meta = await getRecordingMeta(recordingId);
  if (!meta) {
    await showRecordingList("Recording not found in IndexedDB.");
    return;
  }

  rawMeta = meta;
  const [events, assets, chunks] = await Promise.all([
    getAllEvents(recordingId),
    getAssets(recordingId),
    getAudioChunks(recordingId),
  ]);

  rawAssets = assets;
  rawAudio = [];

  // Group audio chunks by trackId and hash each merged Opus track
  const trackMap = new Map<string, { kind: "mic" | "tab"; mime: string; chunks: Uint8Array[] }>();
  for (const c of chunks) {
    let entry = trackMap.get(c.trackId);
    if (!entry) {
      entry = { kind: c.kind, mime: c.mime, chunks: [] };
      trackMap.set(c.trackId, entry);
    }
    entry.chunks.push(c.bytes);
  }
  for (const [trackId, entry] of trackMap.entries()) {
    const merged = concatBytes(entry.chunks);
    if (merged.byteLength === 0) continue;
    const hash = await sha256Short(merged);
    const kindMeta = meta.audioKinds.find((k) => k.id === trackId);
    rawAudio.push({
      id: trackId,
      hash,
      mime: entry.mime,
      bytes: merged,
      startMs: kindMeta?.startMs ?? 0,
      kind: entry.kind,
    });
  }

  durationMs =
    meta.durationMs > 0
      ? meta.durationMs
      : events.length > 0
        ? events[events.length - 1][0]
        : 0;
  trimStartMs = 0;
  trimEndMs = durationMs;
  trimStartInput.value = "0";
  trimEndInput.value = String(Math.round(durationMs));
  trimStartInput.max = String(Math.round(durationMs));
  trimEndInput.max = String(Math.round(durationMs));

  const dcastMeta = buildDcastMeta({ ...meta, durationMs });
  const initialPacked = await packDcast({
    meta: dcastMeta,
    events,
    assets: rawAssets,
    audio: rawAudio,
    urlMap: meta.urlMap,
    fetchedStylesheets: meta.fetchedStylesheets,
    trace: meta.trace,
  });

  // Decode clean baseline document using @domcast/player
  const decoded = await decodeDcastBuffer(initialPacked);
  baseDoc = decoded.doc;
  decoded.dispose();

  workingDoc = baseDoc;
  currentBytes = initialPacked;

  recTitleEl.textContent = meta.title || "Untitled recording";
  const parts = [
    fmtTime(durationMs),
    `${events.length} events`,
    `${rawAssets.length} assets`,
    `${meta.pages.length} page${meta.pages.length === 1 ? "" : "s"}`,
  ];
  if (rawAudio.length > 0) parts.push(`${rawAudio.length} audio`);
  recSubtitleEl.textContent = parts.join(" · ");

  emptyState.hidden = true;
  workspace.hidden = false;

  updateTrimHighlight();
  renderRules();
  renderTicks(baseDoc);
  renderMarkersAndPages(baseDoc);
  await mountPlayer(currentBytes, 0);
}

async function showRecordingList(message?: string): Promise<void> {
  workspace.hidden = true;
  emptyState.hidden = false;
  if (message) emptyMsg.textContent = message;
  recSubtitleEl.textContent = "Local IndexedDB library";
  const list = await listRecordings();
  recordingList.innerHTML = "";

  if (list.length === 0) {
    const p = document.createElement("div");
    p.className = "muted";
    p.textContent = "No recordings yet. Click the domcast toolbar icon on any tab to start recording.";
    recordingList.appendChild(p);
    return;
  }

  for (const item of list) {
    const link = document.createElement("a");
    link.className = "rec-item";
    link.href = `studio.html?id=${encodeURIComponent(item.id)}`;
    const left = document.createElement("div");
    const title = document.createElement("div");
    title.className = "rec-item-title";
    title.textContent = item.title || item.url || item.id;
    const sub = document.createElement("div");
    sub.className = "rec-item-meta";
    sub.textContent = `${fmtTime(item.durationMs)} · ${item.eventCount} events · ${item.assetCount} assets`;
    left.append(title, sub);
    link.appendChild(left);
    recordingList.appendChild(link);
  }
}

async function getPlayerMinJs(): Promise<string> {
  if (cachedPlayerMinJs !== null) return cachedPlayerMinJs;
  const res = await fetch(chrome.runtime.getURL("player.min.js"));
  if (!res.ok) throw new Error("Failed to load bundled player.min.js");
  cachedPlayerMinJs = await res.text();
  return cachedPlayerMinJs;
}

// Wire controls
btnPlay.addEventListener("click", () => {
  if (!player) return;
  if (playing) player.pause();
  else player.play();
});

scrubber.addEventListener("input", () => {
  if (!player) return;
  void player.seek(Number(scrubber.value));
});

btnSpeed.addEventListener("click", () => {
  if (!player) return;
  speedIdx = (speedIdx + 1) % SPEEDS.length;
  player.setRate(SPEEDS[speedIdx]);
});

btnCopyMode.addEventListener("click", () => {
  if (!player) return;
  copyMode = !copyMode;
  if (copyMode && playing) player.pause();
  if (copyMode && redactMode) setRedactMode(false);
  player.setCopyMode(copyMode);
});

btnRedactMode.addEventListener("click", () => {
  const next = !redactMode;
  if (next && copyMode && player) {
    copyMode = false;
    player.setCopyMode(false);
  }
  setRedactMode(next);
});

actRedact.addEventListener("click", () => void applyChosenAction("redact"));
actBlur.addEventListener("click", () => void applyChosenAction("blur"));
actRemove.addEventListener("click", () => void applyChosenAction("remove"));
actCancel.addEventListener("click", () => {
  popover.hidden = true;
  pickerOverlay.hidden = true;
  pendingTarget = null;
});

btnScanPii.addEventListener("click", () => {
  if (!baseDoc) return;
  const doc = computeWorkingDoc();
  const findings = scanPii(doc);
  piiSummaryEl.hidden = false;
  if (findings.length === 0) {
    piiSummaryEl.textContent = "No emails, JWTs, API keys, or Luhn cards detected.";
    btnRedactPii.hidden = true;
  } else {
    piiSummaryEl.textContent = `Found ${findings.length}: ${summarizeFindings(findings)}.`;
    btnRedactPii.hidden = false;
  }
});

btnRedactPii.addEventListener("click", async () => {
  autoPiiApplied = true;
  btnRedactPii.hidden = true;
  piiSummaryEl.textContent = "PII auto-redaction enabled across entire timeline.";
  await rebuildAndReloadPlayer();
  showToast("Auto-redacted detected PII");
});

btnClearRules.addEventListener("click", async () => {
  rules = [];
  autoPiiApplied = false;
  piiSummaryEl.hidden = true;
  btnRedactPii.hidden = true;
  await rebuildAndReloadPlayer();
  showToast("Cleared redaction rules");
});

trimStartInput.addEventListener("change", () => {
  const v = Math.max(0, Math.min(Number(trimStartInput.value) || 0, trimEndMs));
  trimStartMs = v;
  trimStartInput.value = String(Math.round(v));
  updateTrimHighlight();
});

trimEndInput.addEventListener("change", () => {
  const v = Math.max(trimStartMs, Math.min(Number(trimEndInput.value) || 0, durationMs));
  trimEndMs = v;
  trimEndInput.value = String(Math.round(v));
  updateTrimHighlight();
});

btnSetIn.addEventListener("click", () => {
  trimStartMs = Math.min(currentMs, trimEndMs);
  trimStartInput.value = String(Math.round(trimStartMs));
  updateTrimHighlight();
});

btnSetOut.addEventListener("click", () => {
  trimEndMs = Math.max(currentMs, trimStartMs);
  trimEndInput.value = String(Math.round(trimEndMs));
  updateTrimHighlight();
});

btnResetTrim.addEventListener("click", () => {
  trimStartMs = 0;
  trimEndMs = durationMs;
  trimStartInput.value = "0";
  trimEndInput.value = String(Math.round(durationMs));
  updateTrimHighlight();
});

btnExportDcast.addEventListener("click", async () => {
  if (!rawMeta) return;
  btnExportDcast.disabled = true;
  try {
    const { bytes } = await packExportBytes(true);
    triggerDownload(bytes, `${safeSlug(rawMeta.title)}.dcast`, "application/octet-stream");
    showToast(`Exported ${(bytes.byteLength / 1024).toFixed(1)} KB .dcast`);
  } catch (err) {
    showToast(`Export failed: ${err instanceof Error ? err.message : String(err)}`);
  } finally {
    btnExportDcast.disabled = false;
  }
});

btnExportHtml.addEventListener("click", async () => {
  if (!rawMeta) return;
  btnExportHtml.disabled = true;
  try {
    const [{ bytes }, playerMinJs] = await Promise.all([
      packExportBytes(true),
      getPlayerMinJs(),
    ]);
    const html = assembleStandaloneHtml(bytes, playerMinJs, rawMeta.title);
    triggerDownload(html, `${safeSlug(rawMeta.title)}.html`, "text/html;charset=utf-8");
    showToast(`Exported ${(html.length / 1024).toFixed(1)} KB standalone .html`);
  } catch (err) {
    showToast(`Export failed: ${err instanceof Error ? err.message : String(err)}`);
  } finally {
    btnExportHtml.disabled = false;
  }
});

window.addEventListener("keydown", (e) => {
  if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
  if (e.key === " " && player) {
    e.preventDefault();
    if (playing) player.pause();
    else player.play();
  } else if (e.key === "Escape" && redactMode) {
    setRedactMode(false);
  } else if (e.key.toLowerCase() === "r" && player) {
    setRedactMode(!redactMode);
  } else if (e.key.toLowerCase() === "i" && player) {
    btnSetIn.click();
  } else if (e.key.toLowerCase() === "o" && player) {
    btnSetOut.click();
  }
});

const params = new URLSearchParams(location.search);
const recId = params.get("id");
if (recId) {
  void loadRecording(recId).catch((err) => {
    void showRecordingList(`Failed to load recording: ${err instanceof Error ? err.message : String(err)}`);
  });
} else {
  void showRecordingList();
}
