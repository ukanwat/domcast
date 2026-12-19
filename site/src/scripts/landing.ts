// Landing page behaviour. Every demo talks to <domcast-player> (public/assets/player.min.js)
// through its .player API. All URLs are built from the base path, so the page only ever
// requests files under /domcast/.
import { loaded, mountBench, type PlayerEl } from "./bench";

const base = document.body.dataset.base || "/";
const url = (path: string) => base + path;
const $ = <T extends Element = HTMLElement>(sel: string) => document.querySelector(sel) as T;
const fmt = (ms: number) => {
  const s = Math.max(0, ms) / 1000;
  return `${String(Math.floor(s / 60)).padStart(2, "0")}:${(s % 60).toFixed(2).padStart(5, "0")}`;
};

// Theme toggle (shares the docs' key).
$("button.theme")?.addEventListener("click", () => {
  const next = document.documentElement.dataset.theme === "dark" ? "light" : "dark";
  document.documentElement.dataset.theme = next;
  localStorage.setItem("domcast:theme", next);
});

// Scroll position as a playhead under the nav.
const progress = $(".nav-progress");
const onScroll = () => {
  const max = document.documentElement.scrollHeight - innerHeight;
  progress.style.setProperty("--p", String(max > 0 ? scrollY / max : 0));
  progress.parentElement!.classList.toggle("scrolled", scrollY > 8);
};
addEventListener("scroll", onScroll, { passive: true });
onScroll();

// Copy buttons.
for (const el of document.querySelectorAll<HTMLElement>("[data-copy]")) {
  const btn = el.querySelector("button")!;
  let t = 0;
  btn.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(el.dataset.copy || "");
    } catch {
      // Clipboard can be unavailable (insecure context, permissions): select the text instead.
      getSelection()?.selectAllChildren(el.querySelector("code")!);
    }
    btn.classList.add("done");
    clearTimeout(t);
    t = window.setTimeout(() => btn.classList.remove("done"), 1400);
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

// Point every player at its file; stills park at data-at.
for (const el of document.querySelectorAll<PlayerEl>("domcast-player[data-src]")) {
  if (el.dataset.at) el.addEventListener("load", () => el.player?.seek(Number(el.dataset.at)), { once: true });
  el.setAttribute("src", url(el.dataset.src!));
}

// Hero workbench.
mountBench($("#bench"));

// Clocks next to section players.
for (const c of document.querySelectorAll<HTMLElement>("[data-clock]")) {
  loaded($<PlayerEl>(`#${c.dataset.clock}`)).then((p) => p.on("time", (e) => (c.textContent = fmt(e.ms))));
}

// Inspect demo: real CLI output for rec/todo.dcast (written by recordings/make.sh).
const inspectPlayer = $<PlayerEl>("#inspect-player");
const inspectOut = $("#inspect-out");
const inspectJump = $("#inspect-jump");
const tabs: Record<string, { file: string; jumps: (t: string) => [number, string][]; show?: (t: string) => Node[] }> = {
  summary: { file: "rec/todo.inspect.json", jumps: (t) => JSON.parse(t).clicks.map((c: any) => [c.t_ms, c.selector || `(${c.x},${c.y})`]) },
  at: { file: "rec/todo.at-7s.txt", jumps: () => [[7000, "this moment"]] },
  search: { file: "rec/todo.search.json", jumps: (t) => JSON.parse(t).map((h: any) => [h.t_ms, `n${h.node_id}`]) },
  diff: {
    file: "rec/todo.diff.json",
    jumps: () => [[6000, "before"], [8000, "after"]],
    show: (t) => {
      const d = JSON.parse(t);
      const span = (cls: string, text: string) => Object.assign(document.createElement("span"), { className: cls, textContent: text + "\n" });
      return [
        span("c", "# the list before and after the “Active” filter was clicked"),
        ...d.dom_removed.map((l: string) => span("del", "- " + l)),
        ...d.dom_added.map((l: string) => span("add", "+ " + l)),
      ];
    },
  },
};
// Light syntax colouring for the JSON and tree outputs: keys, strings and node ids.
function colour(text: string): Node[] {
  const out: Node[] = [];
  const re = /("(?:[^"\\]|\\.)*")(\s*:)?|(\[node=n\d+\]|@\d+\.\d+s)/g;
  let last = 0;
  for (const m of text.matchAll(re)) {
    out.push(document.createTextNode(text.slice(last, m.index)));
    const s = document.createElement("span");
    s.className = m[3] ? "h" : m[2] ? "c" : "s";
    s.textContent = m[0];
    out.push(s);
    last = m.index! + m[0].length;
  }
  out.push(document.createTextNode(text.slice(last)));
  return out;
}
const cache: Record<string, string> = {};
async function showTab(name: string) {
  for (const b of document.querySelectorAll<HTMLElement>("[data-tab]")) b.setAttribute("aria-selected", String(b.dataset.tab === name));
  cache[name] ??= await fetch(url(tabs[name].file)).then((r) => r.text());
  const flag = document.querySelector<HTMLElement>(`[data-tab="${name}"]`)!.textContent;
  const cmd = Object.assign(document.createElement("span"), { className: "c", textContent: `$ domcast inspect todo.dcast ${flag}\n\n` });
  inspectOut.replaceChildren(cmd, ...(tabs[name].show?.(cache[name]) ?? colour(cache[name])));
  inspectOut.scrollTop = 0;
  inspectJump.replaceChildren();
  for (const [ms, label] of tabs[name].jumps(cache[name]).slice(0, 8)) {
    const b = document.createElement("button");
    b.type = "button";
    b.innerHTML = `<b>${(ms / 1000).toFixed(2)}s</b> `;
    b.append(label);
    b.addEventListener("click", async () => {
      const p = await loaded(inspectPlayer);
      p.pause();
      await p.seek(ms);
    });
    inspectJump.append(b);
  }
}
for (const b of document.querySelectorAll<HTMLElement>("[data-tab]")) b.addEventListener("click", () => showTab(b.dataset.tab!));
showTab("at");

// Edit demo: live CSS injection vs. a file rewritten by `domcast patch`.
const DARK = `body { background: #14161b; color: #e8eaf0; }
.card { background: #1d2027; border-color: #2c303a; }
form, li, footer { border-color: #2c303a; }
input[type=text] { background: #14161b; color: #e8eaf0; border-color: #2c303a; }
.sub, li.done label, footer, .filters a { color: #8b93a5; }
li .tag, .filters a.on { background: #2c303a; color: #c9cedb; }`;
const variants: Record<string, { src: string; file: string; note: string; code: string }> = {
  original: {
    src: "rec/todo.dcast",
    file: "todo.dcast",
    note: "The recording as captured, at 00:07.00.",
    code: `# todo.dcast, as recorded.\n#\n# Two ways to change it, in the tabs above:\n#   injectCSS      restyle the replay in this page\n#   domcast patch  rewrite the file itself`,
  },
  css: {
    src: "rec/todo.dcast",
    file: "landing.js",
    note: "Same file, restyled in this page. undo() puts it back.",
    code: `const undo = player.injectCSS(\`\n${DARK}\`);`,
  },
  patch: {
    src: "rec/todo.patched.dcast",
    file: "todo.patched.dcast",
    note: "A new file. The tags and the old text are gone from every frame.",
    code: `$ domcast patch todo.dcast -o todo.patched.dcast \\\n    --set-text "h1=my list" \\\n    --remove ".tag" \\\n    --replace "Record a real site=Record Hacker News"`,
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
  for (const b of document.querySelectorAll<HTMLElement>("[data-variant]")) b.setAttribute("aria-selected", String(b.dataset.variant === variant));
  editCode.replaceChildren(...colour(v.code));
  $("#edit-file").textContent = v.file;
  const note = document.getElementById("edit-note");
  if (note) note.textContent = v.note;
  undoCss?.();
  undoCss = null;
  if (editor.getAttribute("src") !== url(v.src)) {
    editor.setAttribute("src", url(v.src));
    return;
  }
  const p = await loaded(editor);
  if (variant === "css") undoCss = p.injectCSS(DARK);
}
for (const b of document.querySelectorAll<HTMLElement>("[data-variant]")) {
  b.addEventListener("click", () => { variant = b.dataset.variant!; applyVariant(); });
}
applyVariant();

// Gallery: each replay loads as a still when it scrolls near, and plays (with the stock
// controls) when asked.
const stills = new IntersectionObserver((entries) => {
  for (const e of entries) {
    if (!e.isIntersecting) continue;
    stills.unobserve(e.target);
    const shot = e.target as HTMLElement;
    const p = document.createElement("domcast-player") as PlayerEl;
    p.setAttribute("copy-mode", "");
    p.addEventListener("load", () => p.player!.seek(Number(shot.dataset.at || 0)), { once: true });
    p.setAttribute("src", url(shot.dataset.src!));
    shot.querySelector(".mini")!.prepend(p);
  }
}, { rootMargin: "400px" });
for (const shot of document.querySelectorAll<HTMLElement>(".shot")) {
  stills.observe(shot);
  const btn = shot.querySelector<HTMLButtonElement>(".load")!;
  btn.addEventListener("click", () => {
    const p = shot.querySelector<PlayerEl>("domcast-player");
    btn.remove();
    if (!p) return;
    for (const a of ["controls", "search"]) p.setAttribute(a, "");
    loaded(p).then((pl) => { pl.seek(0); pl.play(); });
  });
}
