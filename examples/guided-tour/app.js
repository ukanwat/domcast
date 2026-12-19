// The player build domcast serves beside this page (`play --browser --wrapper`) and inlines
// (`export --wrapper`): /player.min.js, loaded by index.html, defines window.domcast.
const { createPlayer } = window.domcast;

const $ = (id) => document.getElementById(id);
const src = new URLSearchParams(location.search).get("src") || window.__DOMCAST_DATA_URL__ || "/recording.dcast";

// Override with your own curated copy, selectors, and optional zoom factor.
const CUSTOM_STEPS = null;
// Example:
// const CUSTOM_STEPS = [
//   { at: 0,    end: 2400, selector: "#new-btn",    title: "Create a workspace", body: "Start from a clean project.", zoom: 1.25 },
//   { at: 2400, end: 5600, selector: "#name-input", title: "Pick a slug",        body: "Used for your API base URL.", zoom: 1.3 },
//   { at: 5600, end: 8200, selector: "#submit-btn", title: "Deploy globally",    body: "Live in under 5 seconds.",    zoom: 1.15 },
// ];

const player = await createPlayer($("stage"), {
  src,
  fit: "contain",
  copyMode: false,
  syncAnimations: true,
});

const meta = player.meta();

function deriveSteps() {
  if (CUSTOM_STEPS?.length) return CUSTOM_STEPS;
  const markers = meta.markers ?? [];
  if (markers.length) {
    return markers.map((m, i) => ({
      at: m.t,
      end: markers[i + 1]?.t ?? meta.durationMs,
      selector: m.sel ?? m.targetId ?? meta.clicks?.[i]?.selector ?? null,
      title: m.label ?? m.name,
      body: "Click the pulsing beacon or press Next to continue.",
      zoom: 1.22,
    }));
  }
  const clicks = meta.clicks ?? [];
  if (clicks.length) {
    return clicks.map((c, i) => ({
      at: i === 0 ? 0 : clicks[i - 1].ms,
      end: c.ms,
      selector: c.selector ?? c.nodeId,
      title: c.label ? `Click "${c.label}"` : `Step ${i + 1}`,
      body: "Interact with the highlighted control to advance.",
      zoom: 1.2,
    }));
  }
  return [{ at: 0, end: meta.durationMs, selector: null, title: "Product walkthrough", body: "Press Next to play through.", zoom: 1 }];
}

const steps = deriveSteps();
let index = 0;
let busy = false;

function placeOverlay(step) {
  const viewport = $("viewport");
  const camera = $("camera");
  const beacon = $("beacon");
  const tooltip = $("tooltip");

  const r = step.selector != null ? player.rect(step.selector) : null;
  if (!r || !r.visible) {
    beacon.hidden = true;
    camera.style.transform = "scale(1)";
    tooltip.hidden = false;
    tooltip.style.left = "24px";
    tooltip.style.top = "24px";
    return;
  }

  const { x, y, w, h } = r.screen;
  const cx = x + w / 2;
  const cy = y + h / 2;
  const scale = step.zoom ?? 1;

  // Lossless DOM zoom centered on target element
  camera.style.transformOrigin = `${cx}px ${cy}px`;
  camera.style.transform = `scale(${scale})`;

  // Project beacon & tooltip position into post-zoom viewport space
  const vw = viewport.clientWidth;
  const vh = viewport.clientHeight;
  beacon.hidden = false;
  beacon.style.left = `${cx}px`;
  beacon.style.top = `${cy}px`;

  tooltip.hidden = false;
  const tw = 264;
  const placeLeft = cx + (w * scale) / 2 + tw + 24 > vw;
  const left = placeLeft
    ? Math.max(12, cx - (w * scale) / 2 - tw - 18)
    : Math.min(vw - tw - 12, cx + (w * scale) / 2 + 18);
  const top = Math.max(12, Math.min(vh - 140, cy - 28));
  tooltip.style.left = `${left}px`;
  tooltip.style.top = `${top}px`;
}

async function renderStep(i, animate = false) {
  if (busy) return;
  busy = true;
  index = Math.max(0, Math.min(steps.length - 1, i));
  const step = steps[index];

  $("step-counter").textContent = `Step ${index + 1} of ${steps.length}`;
  $("progress-fill").style.width = `${((index + 1) / steps.length) * 100}%`;
  $("prev-btn").disabled = index === 0;
  const isLast = index === steps.length - 1;
  $("next-btn").textContent = isLast ? "Replay" : "Next";
  $("tooltip-next").textContent = isLast ? "Replay" : "Next";
  $("tooltip-title").textContent = step.title;
  $("tooltip-body").textContent = step.body;

  if (animate) {
    $("beacon").hidden = true;
    await player.playUntil(step.end);
  } else {
    await player.seek(step.at);
  }
  placeOverlay(step);
  busy = false;
}

const goNext = async () => {
  if (index === steps.length - 1) return renderStep(0, false);
  await renderStep(index, true);
  await renderStep(index + 1, false);
};

$("prev-btn").addEventListener("click", () => renderStep(index - 1, false));
$("next-btn").addEventListener("click", goNext);
$("tooltip-next").addEventListener("click", goNext);
$("beacon").addEventListener("click", goNext);
window.addEventListener("resize", () => placeOverlay(steps[index]));
window.addEventListener("keydown", (e) => {
  if (e.key === "ArrowRight") goNext();
  if (e.key === "ArrowLeft") renderStep(index - 1, false);
});

await renderStep(0, false);
