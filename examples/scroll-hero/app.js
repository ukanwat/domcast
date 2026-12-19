// The player build domcast serves beside this page (`play --browser --wrapper`) and inlines
// (`export --wrapper`): /player.min.js, loaded by index.html, defines window.domcast.
const { createPlayer } = window.domcast;

const $ = (id) => document.getElementById(id);
const src = new URLSearchParams(location.search).get("src") || window.__DOMCAST_DATA_URL__ || "/recording.dcast";

// Anchor callouts to timestamps and CSS selectors inside your recording.
const CALLOUTS = [
  { from: 0.05, to: 0.35, selector: "header, nav, h1", kicker: "01", title: "Instant load — zero video bloat" },
  { from: 0.38, to: 0.68, selector: "button, [role='button']", kicker: "02", title: "Every interaction stays crisp" },
  { from: 0.72, to: 0.98, selector: "main, article, section", kicker: "03", title: "Real DOM, copyable & searchable" },
];

const player = await createPlayer($("stage"), {
  src,
  fit: "contain",
  copyMode: true,
  syncAnimations: true,
});

const duration = Math.max(1, player.meta().durationMs);

function updateCallout(progress) {
  const el = $("callout");
  const active = CALLOUTS.find((c) => progress >= c.from && progress <= c.to);
  if (!active) {
    el.hidden = true;
    return;
  }

  const r = player.rect(active.selector);
  if (!r || !r.visible) {
    el.hidden = true;
    return;
  }

  $("callout-kicker").textContent = active.kicker;
  $("callout-title").textContent = active.title;
  el.hidden = false;

  const frame = el.parentElement;
  const x = Math.min(frame.clientWidth - 260, Math.max(12, r.screen.x));
  const y = r.screen.y > 68 ? r.screen.y - 58 : Math.min(frame.clientHeight - 56, r.screen.y + r.screen.h + 12);
  el.style.transform = `translate(${x}px, ${y}px)`;
}

async function renderAtProgress(progress) {
  const p = Math.min(1, Math.max(0, progress));
  $("meter-fill").style.width = `${p * 100}%`;
  await player.seek(Math.round(p * duration));
  updateCallout(p);
}

let queued = false;
function onScroll() {
  if (queued) return;
  queued = true;
  requestAnimationFrame(async () => {
    queued = false;
    const story = $("story");
    const rect = story.getBoundingClientRect();
    const scrollable = Math.max(1, story.offsetHeight - window.innerHeight);
    await renderAtProgress(-rect.top / scrollable);
  });
}

window.addEventListener("scroll", onScroll, { passive: true });
window.addEventListener("resize", onScroll);
window.__domcastRender = async (ms) => renderAtProgress(ms / duration);

await renderAtProgress(0);
