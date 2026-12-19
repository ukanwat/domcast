import type { Message, Status } from "./background";

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const badge = $("status-badge");
const errorEl = $("error-banner");
const idleView = $("idle-view");
const recView = $("rec-view");
const tabTitle = $("tab-title");
const tabUrl = $("tab-url");
const optTrace = $<HTMLInputElement>("opt-trace");
const btnStart = $<HTMLButtonElement>("btn-start");
const btnStop = $<HTMLButtonElement>("btn-stop");
const timer = $("timer");
const markerForm = $<HTMLFormElement>("marker-form");
const markerInput = $<HTMLInputElement>("marker-input");
const lastEl = $("last");

async function send<T>(msg: Message): Promise<T> {
  const res = (await chrome.runtime.sendMessage(msg)) as { ok: boolean; value?: T; error?: string };
  if (!res?.ok) throw new Error(res?.error ?? "no response");
  return res.value as T;
}

function fmt(ms: number): string {
  const s = Math.max(0, ms) / 1000;
  return `${String(Math.floor(s / 60)).padStart(2, "0")}:${(s % 60).toFixed(1).padStart(4, "0")}`;
}

let clock = 0;
function render(s: Status): void {
  const recording = s.state !== "idle";
  idleView.hidden = recording;
  recView.hidden = !recording;
  badge.textContent = s.state === "idle" ? "Idle" : s.state === "recording" ? "Recording" : s.state === "starting" ? "Starting" : "Saving";
  badge.classList.toggle("badge-rec", recording);
  btnStop.disabled = s.state !== "recording";
  clearInterval(clock);
  if (recording) {
    const tick = () => (timer.textContent = fmt(Date.now() - s.startedAt));
    tick();
    clock = setInterval(tick, 100) as unknown as number;
  }
  errorEl.hidden = !(s.state === "idle" && s.error);
  if (s.state === "idle") {
    errorEl.textContent = s.error ?? "";
    lastEl.hidden = !s.last;
    if (s.last) lastEl.textContent = `Saved ${s.last.name} (${(s.last.bytes / 1024).toFixed(0)} KB)`;
  }
}

async function run(action: () => Promise<Status | unknown>): Promise<void> {
  try {
    const s = await action();
    if (s && typeof s === "object" && "state" in s) render(s as Status);
  } catch (e) {
    errorEl.hidden = false;
    errorEl.textContent = e instanceof Error ? e.message : String(e);
  }
}

btnStart.addEventListener("click", () =>
  run(async () => {
    const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
    if (tab?.id === undefined) throw new Error("no active tab");
    return send<Status>({ type: "start", tabId: tab.id, trace: optTrace.checked });
  }),
);
btnStop.addEventListener("click", () => run(() => send<Status>({ type: "stop" })));
markerForm.addEventListener("submit", (e) => {
  e.preventDefault();
  void run(() => send({ type: "mark", label: markerInput.value || undefined }).then(() => (markerInput.value = "")));
});

void (async () => {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  tabTitle.textContent = tab?.title ?? "—";
  tabUrl.textContent = tab?.url ?? "";
  render(await send<Status>({ type: "status" }));
})();
