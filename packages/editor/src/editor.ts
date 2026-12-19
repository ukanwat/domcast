// Standalone .dcast editor: open a file (picker, drop, or the extension's handoff), preview it
// with @domcast/player, trim and redact with @domcast/core (the CLI's edit/patch/redact code
// compiled to WebAssembly), export. Every operation returns a new archive; Undo restores the
// previous one.

import { createPlayer, type DomcastPlayer } from "@domcast/player";
import { init, decode, patch, redactPii, trim, verify, verifyNoPii, type PatchOp } from "@domcast/core";
import { getRecording } from "./store";

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const ui = {
  title: $("title"),
  file: $<HTMLInputElement>("file"),
  undo: $<HTMLButtonElement>("undo"),
  export: $<HTMLButtonElement>("export"),
  drop: $("drop"),
  work: $("work"),
  stage: $("stage"),
  play: $<HTMLButtonElement>("play"),
  scrub: $<HTMLInputElement>("scrub"),
  time: $("time"),
  trimStart: $<HTMLInputElement>("trim-start"),
  trimEnd: $<HTMLInputElement>("trim-end"),
  info: $("info"),
  status: $("status"),
};

const coreReady = init(new URL("core_bg.wasm", import.meta.url));

let name = "recording.dcast";
let bytes: Uint8Array | null = null;
const history: Uint8Array[] = [];
let player: DomcastPlayer | null = null;
let ms = 0;
let playing = false;

function status(text: string, error = false): void {
  ui.status.textContent = text;
  ui.status.classList.toggle("error", error);
}

async function show(next: Uint8Array): Promise<void> {
  await coreReady;
  const { doc } = await decode(next);
  const check = await verify(next);
  bytes = next;
  player?.destroy();
  ui.stage.replaceChildren();
  player = await createPlayer(ui.stage, { src: next.slice().buffer, fit: "contain" });
  const duration = player.meta().durationMs;
  ms = 0;
  playing = false;
  ui.play.textContent = "Play";
  ui.scrub.max = String(duration);
  ui.scrub.value = "0";
  ui.trimStart.value = "0";
  ui.trimEnd.value = String(duration);
  player.on("time", (e) => {
    ms = e.ms;
    ui.scrub.value = String(e.ms);
    ui.time.textContent = `${(e.ms / 1000).toFixed(1)} / ${(e.durationMs / 1000).toFixed(1)} s`;
  });
  player.on("state", (e) => {
    playing = e.playing;
    ui.play.textContent = e.playing ? "Pause" : "Play";
  });
  await player.seek(0);
  ui.time.textContent = `0.0 / ${(duration / 1000).toFixed(1)} s`;
  ui.title.textContent = `${name} — ${doc.meta.title || doc.meta.url}`;
  const rows: [string, string][] = [
    ["URL", doc.meta.url],
    ["Duration", `${(duration / 1000).toFixed(2)} s`],
    ["Pages", String(doc.meta.pages.length)],
    ["Events", String(doc.events.length)],
    ["Size", `${(next.length / 1024).toFixed(1)} KB`],
    ["Verify", check.ok ? "ok" : check.violations.map((v) => v.code).join(", ")],
  ];
  ui.info.replaceChildren(
    ...rows.flatMap(([k, v]) => {
      const dt = document.createElement("dt");
      dt.textContent = k;
      const dd = document.createElement("dd");
      dd.textContent = v;
      return [dt, dd];
    }),
  );
  ui.drop.hidden = true;
  ui.work.hidden = false;
  ui.export.disabled = false;
  ui.undo.disabled = history.length === 0;
}

async function open(input: Uint8Array, fileName: string): Promise<void> {
  try {
    name = fileName;
    history.length = 0;
    await show(input);
    status(`Opened ${fileName}`);
  } catch (e) {
    status(`Could not open ${fileName}: ${e instanceof Error ? e.message : e}`, true);
  }
}

/** Runs an edit on the current archive; the result becomes current, the old one undoable. */
async function apply(label: string, op: (b: Uint8Array) => Promise<Uint8Array>): Promise<void> {
  if (!bytes) return;
  const before = bytes;
  try {
    const after = await op(before);
    history.push(before);
    await show(after);
    status(label);
  } catch (e) {
    status(`${label} failed: ${e instanceof Error ? e.message : e}`, true);
  }
}

ui.file.addEventListener("change", async () => {
  const f = ui.file.files?.[0];
  if (f) await open(new Uint8Array(await f.arrayBuffer()), f.name);
});
for (const ev of ["dragenter", "dragover"]) {
  document.addEventListener(ev, (e) => {
    e.preventDefault();
    ui.drop.classList.add("over");
  });
}
document.addEventListener("dragleave", () => ui.drop.classList.remove("over"));
document.addEventListener("drop", async (e) => {
  e.preventDefault();
  ui.drop.classList.remove("over");
  const f = e.dataTransfer?.files?.[0];
  if (f) await open(new Uint8Array(await f.arrayBuffer()), f.name);
});

ui.play.addEventListener("click", () => {
  if (!player) return;
  if (playing) player.pause();
  else player.play();
});
ui.scrub.addEventListener("input", () => void player?.seek(Number(ui.scrub.value)));
$("set-start").addEventListener("click", () => (ui.trimStart.value = String(Math.round(ms))));
$("set-end").addEventListener("click", () => (ui.trimEnd.value = String(Math.round(ms))));
$("trim").addEventListener("click", () => {
  const start = Number(ui.trimStart.value);
  const end = Number(ui.trimEnd.value);
  void apply(`Trimmed to ${start}–${end} ms`, async (b) => (await trim(b, { start, end })).bytes);
});
$("redact-pii").addEventListener("click", () =>
  apply("Redacted PII", async (b) => {
    const out = (await redactPii(b)).bytes;
    const left = await verifyNoPii(out);
    if (!left.ok) throw new Error(`${left.findings.length} PII findings remain`);
    return out;
  }),
);
$("redact-text-go").addEventListener("click", () => {
  const match = $<HTMLInputElement>("redact-text").value;
  if (match) void apply(`Redacted “${match}”`, async (b) => redactOrThrow(b, { op: "redact", match }));
});
$("redact-sel-go").addEventListener("click", () => {
  const selector = $<HTMLInputElement>("redact-sel").value;
  if (selector) void apply(`Redacted ${selector}`, async (b) => redactOrThrow(b, { op: "redact", selector }));
});
ui.undo.addEventListener("click", async () => {
  const prev = history.pop();
  if (prev) {
    await show(prev);
    status("Undone");
  }
});
ui.export.addEventListener("click", () => {
  if (!bytes) return;
  const a = document.createElement("a");
  a.href = URL.createObjectURL(new Blob([bytes.slice().buffer], { type: "application/octet-stream" }));
  a.download = name.endsWith(".dcast") ? name : `${name}.dcast`;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 10_000);
});

async function redactOrThrow(b: Uint8Array, op: PatchOp): Promise<Uint8Array> {
  const out = await patch(b, [op]);
  if (out.report.total_matches === 0) throw new Error("nothing matched");
  return out.bytes;
}

// Opened by the extension after Stop: editor.html?id=<recording id>.
const id = new URLSearchParams(location.search).get("id");
if (id && typeof indexedDB !== "undefined") {
  void getRecording(id).then(
    (rec) => (rec ? open(rec.bytes, rec.name) : status(`Recording ${id} not found`, true)),
    (e) => status(String(e), true),
  );
}

// For tests and automation: the current archive.
(globalThis as any).domcastEditor = { open, current: () => bytes, history: () => history.length };
