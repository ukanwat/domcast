import type { RecordingStatus, RuntimeMessage } from "./messages";

const badgeEl = document.getElementById("status-badge") as HTMLSpanElement;
const errorEl = document.getElementById("error-banner") as HTMLDivElement;
const idleView = document.getElementById("idle-view") as HTMLElement;
const recView = document.getElementById("rec-view") as HTMLElement;

const tabTitleEl = document.getElementById("tab-title") as HTMLDivElement;
const tabUrlEl = document.getElementById("tab-url") as HTMLDivElement;
const optMic = document.getElementById("opt-mic") as HTMLInputElement;
const optTabAudio = document.getElementById("opt-tab-audio") as HTMLInputElement;
const optTrace = document.getElementById("opt-trace") as HTMLInputElement;
const btnHostPerm = document.getElementById("btn-host-perm") as HTMLButtonElement;
const btnStart = document.getElementById("btn-start") as HTMLButtonElement;
const btnOpenLast = document.getElementById("btn-open-last") as HTMLButtonElement;

const timerEl = document.getElementById("timer") as HTMLSpanElement;
const statEvents = document.getElementById("stat-events") as HTMLSpanElement;
const statAssets = document.getElementById("stat-assets") as HTMLSpanElement;
const statPages = document.getElementById("stat-pages") as HTMLSpanElement;
const statMarkers = document.getElementById("stat-markers") as HTMLSpanElement;
const markerForm = document.getElementById("marker-form") as HTMLFormElement;
const markerInput = document.getElementById("marker-input") as HTMLInputElement;
const btnStop = document.getElementById("btn-stop") as HTMLButtonElement;

let pollTimer: number | null = null;
let rafTimer: number | null = null;
let currentStartedAt: number | null = null;

function fmtTimer(ms: number): string {
  const safe = Math.max(0, ms);
  const tenths = Math.floor(safe / 100) % 10;
  const totalSec = Math.floor(safe / 1000);
  const sec = totalSec % 60;
  const min = Math.floor(totalSec / 60);
  return `${String(min).padStart(2, "0")}:${String(sec).padStart(2, "0")}.${tenths}`;
}

function sendMsg<R = RecordingStatus>(msg: RuntimeMessage): Promise<R> {
  return chrome.runtime.sendMessage<RuntimeMessage, R>(msg);
}

function startLiveClock(startedAt: number): void {
  currentStartedAt = startedAt;
  if (rafTimer !== null) return;
  const tick = () => {
    if (currentStartedAt === null) {
      rafTimer = null;
      return;
    }
    timerEl.textContent = fmtTimer(Date.now() - currentStartedAt);
    rafTimer = requestAnimationFrame(tick);
  };
  rafTimer = requestAnimationFrame(tick);
}

function stopLiveClock(): void {
  currentStartedAt = null;
  if (rafTimer !== null) {
    cancelAnimationFrame(rafTimer);
    rafTimer = null;
  }
}

function renderStatus(status: RecordingStatus): void {
  if (status.error) {
    errorEl.textContent = status.error;
    errorEl.hidden = false;
  } else {
    errorEl.hidden = true;
  }

  const isRec = status.state === "recording";
  idleView.hidden = isRec;
  recView.hidden = !isRec;

  badgeEl.textContent = isRec ? "Recording" : "Idle";
  badgeEl.classList.toggle("recording", isRec);

  if (isRec) {
    if (status.startedAt !== null) {
      startLiveClock(status.startedAt);
    } else {
      timerEl.textContent = fmtTimer(status.elapsedMs);
    }
    statEvents.textContent = String(status.eventCount);
    statAssets.textContent = String(status.assetCount);
    statPages.textContent = String(status.epoch + 1);
    statMarkers.textContent = String(status.markerCount);
  } else {
    stopLiveClock();
    tabTitleEl.textContent = status.tabTitle || "Current tab";
    tabUrlEl.textContent = status.tabUrl || "";
    btnHostPerm.hidden = status.hostPermissionGranted;
    btnOpenLast.hidden = !status.lastRecordingId;
    btnOpenLast.dataset.recordingId = status.lastRecordingId ?? "";
  }
}

async function refresh(): Promise<void> {
  try {
    const status = await sendMsg<RecordingStatus>({ type: "popup:get-status" });
    renderStatus(status);
  } catch (err) {
    errorEl.textContent = err instanceof Error ? err.message : String(err);
    errorEl.hidden = false;
  }
}

btnHostPerm.addEventListener("click", async () => {
  try {
    const granted = await chrome.permissions.request({ origins: ["<all_urls>"] });
    btnHostPerm.hidden = granted;
  } catch {
    // ignore
  }
});

btnStart.addEventListener("click", async () => {
  btnStart.disabled = true;
  try {
    const status = await sendMsg<RecordingStatus>({
      type: "popup:start",
      options: {
        mic: optMic.checked,
        tabAudio: optTabAudio.checked,
        trace: optTrace.checked,
      },
    });
    renderStatus(status);
  } finally {
    btnStart.disabled = false;
  }
});

btnStop.addEventListener("click", async () => {
  btnStop.disabled = true;
  try {
    await sendMsg({ type: "popup:stop" });
    window.close();
  } finally {
    btnStop.disabled = false;
  }
});

markerForm.addEventListener("submit", async (e) => {
  e.preventDefault();
  const label = markerInput.value.trim();
  markerInput.value = "";
  const status = await sendMsg<RecordingStatus>({
    type: "popup:mark",
    label: label || undefined,
  });
  renderStatus(status);
});

btnOpenLast.addEventListener("click", async () => {
  const id = btnOpenLast.dataset.recordingId || undefined;
  await sendMsg({ type: "popup:open-studio", recordingId: id });
  window.close();
});

void refresh();
pollTimer = window.setInterval(() => {
  void refresh();
}, 600);

window.addEventListener("unload", () => {
  stopLiveClock();
  if (pollTimer !== null) {
    window.clearInterval(pollTimer);
    pollTimer = null;
  }
});
