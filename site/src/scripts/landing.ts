// Landing page behaviour. Every demo talks to <domcast-player> (public/assets/player.min.js)
// through its .player API. All URLs are built from the base path, so the page only ever
// requests files under /domcast/.
type Player = {
  seek(ms: number): Promise<void>;
  pause(): void;
  search(q: string): { ms: number }[];
  injectCSS(css: string): () => void;
};
type PlayerEl = HTMLElement & { player: Player | null };

const base = document.body.dataset.base || "/";
const url = (path: string) => base + path;
const $ = <T extends Element = HTMLElement>(sel: string) => document.querySelector(sel) as T;

// Theme toggle (shares the docs' key).
$("button.theme")?.addEventListener("click", () => {
  const next = document.documentElement.dataset.theme === "dark" ? "light" : "dark";
  document.documentElement.dataset.theme = next;
  localStorage.setItem("domcast:theme", next);
});

// Copy command.
for (const el of document.querySelectorAll<HTMLElement>("[data-copy]")) {
  const btn = el.querySelector("button");
  btn?.addEventListener("click", async () => {
    await navigator.clipboard.writeText(el.dataset.copy || "");
    btn.textContent = "Copied";
    setTimeout(() => (btn.textContent = "Copy"), 1500);
  });
}

// File sizes come from the files, so the page can't drift from rec/.
const kb = (n: number) => (n < 10240 ? `${(n / 1024).toFixed(1)} KB` : `${Math.round(n / 1024)} KB`);
for (const el of document.querySelectorAll<HTMLElement>("[data-size-of]")) {
  fetch(url(el.dataset.sizeOf!), { method: "HEAD" })
    .then((r) => Number(r.headers.get("content-length")))
    .then((n) => { if (n) el.textContent = kb(n); })
    .catch(() => {});
}

function loaded(el: PlayerEl): Promise<Player> {
  return el.player ? Promise.resolve(el.player) : new Promise((r) => el.addEventListener("load", () => r(el.player!), { once: true }));
}

// Point every player at its file; stills park at data-at.
for (const el of document.querySelectorAll<PlayerEl>("domcast-player[data-src]")) {
  if (el.dataset.at) el.addEventListener("load", () => el.player?.seek(Number(el.dataset.at)), { once: true });
  el.setAttribute("src", url(el.dataset.src!));
}

// Inspect demo: real CLI output for rec/todo.dcast (written by recordings/make.sh).
const inspectPlayer = $<PlayerEl>("#inspect-player");
const inspectOut = $("#inspect-out");
const inspectJump = $("#inspect-jump");
const tabs: Record<string, { file: string; jumps: (t: string) => [number, string][] }> = {
  summary: { file: "rec/todo.inspect.json", jumps: (t) => JSON.parse(t).clicks.map((c: any) => [c.t_ms, c.selector || `(${c.x},${c.y})`]) },
  at: { file: "rec/todo.at-7s.txt", jumps: () => [[7000, "this moment"]] },
  search: { file: "rec/todo.search.json", jumps: (t) => JSON.parse(t).map((h: any) => [h.t_ms, `n${h.node_id}`]) },
};
const cache: Record<string, string> = {};
async function showTab(name: string) {
  for (const b of document.querySelectorAll<HTMLElement>(".tabs button")) b.setAttribute("aria-selected", String(b.dataset.tab === name));
  cache[name] ??= await fetch(url(tabs[name].file)).then((r) => r.text());
  inspectOut.textContent = cache[name];
  inspectJump.replaceChildren();
  for (const [ms, label] of tabs[name].jumps(cache[name]).slice(0, 8)) {
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = `${(ms / 1000).toFixed(2)}s ${label}`;
    b.addEventListener("click", async () => {
      const p = await loaded(inspectPlayer);
      p.pause();
      await p.seek(ms);
    });
    inspectJump.append(b);
  }
}
for (const b of document.querySelectorAll<HTMLElement>(".tabs button")) b.addEventListener("click", () => showTab(b.dataset.tab!));
showTab("summary");
loaded(inspectPlayer).then((p) => p.seek(7000));

// Edit demo: live CSS injection vs. a file rewritten by `domcast patch`.
const DARK = `body { background: #14161b; color: #e8eaf0; }
.card { background: #1d2027; border-color: #2c303a; }
form, li, footer { border-color: #2c303a; }
input[type=text] { background: #14161b; color: #e8eaf0; border-color: #2c303a; }
.sub, li.done label, footer, .filters a { color: #8b93a5; }
li .tag, .filters a.on { background: #2c303a; color: #c9cedb; }`;
const variants: Record<string, { src: string; code: string }> = {
  original: { src: "rec/todo.dcast", code: "todo.dcast, as recorded." },
  css: { src: "rec/todo.dcast", code: `const undo = player.injectCSS(\`\n${DARK}\`);\n\n// same file, restyled in this page;\n// undo() puts it back` },
  patch: {
    src: "rec/todo.patched.dcast",
    code: `domcast patch todo.dcast -o todo.patched.dcast \\\n  --set-text "h1=my list" \\\n  --remove ".tag" \\\n  --replace "Record a real site=Record Hacker News" \\\n  --redact "#count"\n\n# a new file: the tags, the old text and every\n# version of the item count are gone from every\n# frame, not covered up`,
  },
};
const editor = $<PlayerEl>("#editor");
const editCode = $("#edit-code");
let variant = "original";
let undoCss: (() => void) | null = null;
editor.addEventListener("load", async () => {
  undoCss = null;
  await editor.player!.seek(7000);
  if (variant === "css") undoCss = editor.player!.injectCSS(DARK);
});
async function applyVariant() {
  const v = variants[variant];
  editCode.textContent = v.code;
  undoCss?.();
  undoCss = null;
  if (editor.getAttribute("src") !== url(v.src)) {
    editor.setAttribute("src", url(v.src));
    return;
  }
  const p = await loaded(editor);
  if (variant === "css") undoCss = p.injectCSS(DARK);
}
for (const r of document.querySelectorAll<HTMLInputElement>("input[name=variant]")) {
  r.addEventListener("change", () => { variant = r.value; applyVariant(); });
}
editCode.textContent = variants.original.code;

// Diff demo: `inspect --diff 6.0s..8.0s --json`, shown as -/+ lines.
fetch(url("rec/todo.diff.json"))
  .then((r) => r.json())
  .then((d) => {
    const out = $("#diff-out");
    out.replaceChildren();
    const line = (cls: string, text: string) => {
      const s = document.createElement("span");
      s.className = cls;
      s.textContent = text + "\n";
      out.append(s);
    };
    for (const l of d.dom_removed) line("del", "- " + l);
    for (const l of d.dom_added) line("add", "+ " + l);
  });

// Gallery: create the player only when asked.
for (const shot of document.querySelectorAll<HTMLElement>(".shot")) {
  shot.querySelector(".load")!.addEventListener("click", () => {
    const p = document.createElement("domcast-player");
    p.className = "player";
    for (const a of ["controls", "copy-mode", "search", "autoplay"]) p.setAttribute(a, "");
    p.setAttribute("src", url(shot.dataset.src!));
    const stage = shot.querySelector<HTMLElement>(".shot-stage")!;
    stage.style.setProperty("--r", shot.dataset.ratio!);
    stage.replaceChildren(p);
    shot.classList.add("open");
  });
}
