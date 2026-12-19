// Everything here talks to <domcast-player> (assets/player.min.js) and its .player API.
const $ = (sel) => document.querySelector(sel);

function kb(bytes) {
  return bytes < 1024 ? `${bytes} B` : `${(bytes / 1024).toFixed(bytes < 10240 ? 1 : 0)} KB`;
}

// File sizes come from the files themselves, so the page can't drift from rec/.
for (const el of document.querySelectorAll("[data-size-of]")) {
  if (el.dataset.gzip) continue;
  fetch(el.dataset.sizeOf, { method: "HEAD" })
    .then((r) => Number(r.headers.get("content-length")))
    .then((n) => { if (n) el.textContent = kb(n); })
    .catch(() => {});
}

function whenLoaded(el) {
  return el.player ? Promise.resolve(el.player) : new Promise((r) => el.addEventListener("load", () => r(el.player), { once: true }));
}

async function seekHero(ms) {
  const hero = $("#hero");
  const player = await whenLoaded(hero);
  player.pause();
  await player.seek(ms);
  hero.scrollIntoView({ behavior: "smooth", block: "center" });
}

// Inspect: the real CLI output for rec/todo.dcast (written by site/recordings/make.sh).
const inspectOut = $("#inspect-out");
const inspectJump = $("#inspect-jump");
const tabs = {
  summary: {
    file: "rec/todo.inspect.json",
    jumps: (text) => JSON.parse(text).clicks.map((c) => [c.t_ms, c.selector || `(${c.x},${c.y})`]),
  },
  at: { file: "rec/todo.at-7s.txt", jumps: () => [[7000, "this moment"]] },
  search: {
    file: "rec/todo.search.json",
    jumps: (text) => JSON.parse(text).map((h) => [h.t_ms, `n${h.node_id}`]),
  },
};
const cache = {};

async function showTab(name) {
  for (const b of document.querySelectorAll(".tabs button")) b.setAttribute("aria-selected", String(b.dataset.tab === name));
  const tab = tabs[name];
  cache[name] ??= await fetch(tab.file).then((r) => r.text());
  inspectOut.textContent = cache[name];
  inspectJump.textContent = "Jump the player above to: ";
  for (const [ms, label] of tab.jumps(cache[name])) {
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = `${(ms / 1000).toFixed(2)}s ${label}`;
    b.addEventListener("click", () => seekHero(ms));
    inspectJump.append(b);
  }
}
for (const b of document.querySelectorAll(".tabs button")) b.addEventListener("click", () => showTab(b.dataset.tab));
showTab("summary");

// Edit: a live CSS injection vs. a file rewritten by `domcast patch`.
const DARK = `body { background: #14161b; color: #e8eaf0; }
.card { background: #1d2027; border-color: #2c303a; }
form, li, footer { border-color: #2c303a; }
input[type=text] { background: #14161b; color: #e8eaf0; border-color: #2c303a; }
.sub, li.done label, footer, .filters a { color: #8b93a5; }
li .tag, .filters a.on { background: #2c303a; color: #c9cedb; }`;

const variants = {
  original: { src: "rec/todo.dcast", code: "rec/todo.dcast, as recorded." },
  css: {
    src: "rec/todo.dcast",
    code: `const undo = player.injectCSS(\`\n${DARK}\`);\n\n// same file, restyled in this page; undo() puts it back`,
  },
  patch: {
    src: "rec/todo.patched.dcast",
    code: `domcast patch todo.dcast -o todo.patched.dcast \\\n  --set-text "h1=my list" \\\n  --remove ".tag" \\\n  --replace "Record a real site=Record Hacker News"\n\n# a new file: the tags and the old text are gone from every\n# frame (inspect --search finds nothing), not covered up`,
  },
};
const editor = $("#editor");
const editCode = $("#edit-code");
let variant = "original";
let undoCss = null;

async function applyVariant() {
  const v = variants[variant];
  editCode.textContent = v.code;
  undoCss?.();
  undoCss = null;
  if (editor.getAttribute("src") !== v.src) {
    editor.setAttribute("src", v.src);
    return; // the load handler below finishes the job
  }
  const player = await whenLoaded(editor);
  if (variant === "css") undoCss = player.injectCSS(DARK);
}
editor.addEventListener("load", async () => {
  undoCss = null;
  await editor.player.seek(7000);
  if (variant === "css") undoCss = editor.player.injectCSS(DARK);
});
for (const r of document.querySelectorAll("input[name=variant]")) {
  r.addEventListener("change", () => { variant = r.value; applyVariant(); });
}
editCode.textContent = variants.original.code;

// Recordings: create the player only when asked.
for (const card of document.querySelectorAll(".card")) {
  card.querySelector(".load").addEventListener("click", () => {
    const p = document.createElement("domcast-player");
    p.className = "player";
    for (const a of ["controls", "copy-mode", "search", "autoplay"]) p.setAttribute(a, "");
    p.setAttribute("src", card.dataset.src);
    const stage = card.querySelector(".card-stage");
    stage.style.setProperty("--r", card.dataset.ratio);
    stage.replaceChildren(p);
    card.classList.add("open");
  });
}
