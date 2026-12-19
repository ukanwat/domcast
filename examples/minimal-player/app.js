// The player build domcast serves beside this page (`play --browser --wrapper`) and inlines
// (`export --wrapper`): /player.min.js, loaded by index.html, defines window.domcast.
const { createPlayer } = window.domcast;

const $ = (id) => document.getElementById(id);
const fmt = (ms) => {
  const s = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
};

const src = new URLSearchParams(location.search).get("src") || window.__DOMCAST_DATA_URL__ || "/recording.dcast";
const player = await createPlayer($("stage"), {
  src,
  fit: "contain",
  copyMode: true,
  syncAnimations: true,
});

const meta = player.meta();
const duration = Math.max(1, meta.durationMs);
let playing = false;
let copyEnabled = false;
let disposeCopyCss = null;
let currentMs = 0;

// Render subtle timeline ticks for recorded clicks
for (const c of meta.clicks ?? []) {
  const tick = document.createElement("span");
  tick.className = "tick";
  tick.style.left = `${Math.min(100, (c.ms / duration) * 100)}%`;
  $("ticks").append(tick);
}

const syncUi = (ms) => {
  currentMs = Math.max(0, Math.min(duration, ms));
  $("scrub").value = String(Math.round((currentMs / duration) * 1000));
  $("time").textContent = `${fmt(currentMs)} / ${fmt(duration)}`;
};
syncUi(0);

player.onFrame((ms) => syncUi(ms));

const setPlaying = (next) => {
  playing = next;
  $("toggle").textContent = playing ? "Pause" : "Play";
  $("toggle").setAttribute("aria-label", playing ? "Pause" : "Play");
  if (playing) {
    if (copyEnabled) toggleCopy(false);
    player.play();
  } else {
    player.pause();
  }
};

const toggleCopy = (force) => {
  copyEnabled = force ?? !copyEnabled;
  $("copy-toggle").setAttribute("aria-pressed", String(copyEnabled));
  if (copyEnabled) {
    setPlaying(false);
    disposeCopyCss = player.injectCSS("*, *::before, *::after { user-select: text !important; cursor: text !important; }");
  } else {
    disposeCopyCss?.();
    disposeCopyCss = null;
  }
};

const toggleSearch = (open) => {
  const panel = $("search-panel");
  const show = open ?? panel.hidden;
  panel.hidden = !show;
  $("search-toggle").setAttribute("aria-expanded", String(show));
  if (show) $("search-input").focus();
};

const runSearch = (query) => {
  const list = $("search-results");
  list.replaceChildren();
  const q = query.trim();
  if (!q) { $("search-count").textContent = ""; return; }
  const hits = player.search(q);
  $("search-count").textContent = `${hits.length} hit${hits.length === 1 ? "" : "s"}`;
  for (const hit of hits.slice(0, 12)) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "result";
    btn.innerHTML = `<span class="result-t">${fmt(hit.ms)}</span><span></span>`;
    btn.lastChild.textContent = hit.snippet;
    btn.addEventListener("click", async () => { setPlaying(false); await player.seek(hit.ms); syncUi(hit.ms); });
    list.append(btn);
  }
};

$("toggle").addEventListener("click", () => setPlaying(!playing));
$("rate").addEventListener("change", (e) => player.setRate(Number(e.target.value)));
$("copy-toggle").addEventListener("click", () => toggleCopy());
$("search-toggle").addEventListener("click", () => toggleSearch());
$("scrub").addEventListener("input", async (e) => {
  setPlaying(false);
  const targetMs = (Number(e.target.value) / 1000) * duration;
  await player.seek(targetMs);
  syncUi(targetMs);
});
$("search-panel").addEventListener("submit", (e) => { e.preventDefault(); runSearch($("search-input").value); });
$("search-input").addEventListener("input", (e) => runSearch(e.target.value));

window.addEventListener("keydown", (e) => {
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "f") {
    e.preventDefault();
    toggleSearch(true);
  } else if (e.key === " " && document.activeElement?.tagName !== "INPUT") {
    e.preventDefault();
    setPlaying(!playing);
  } else if (e.key === "Escape" && !$("search-panel").hidden) {
    toggleSearch(false);
  }
});

window.__domcastRender = async (ms) => { await player.seek(ms); syncUi(ms); };
