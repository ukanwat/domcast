// One tide and one harbour for the whole site. Everything is a pure function of the hour, so every
// visit shows the same day. No clock, no network, no randomness.
export const CHANNEL = 5; // charted depth of the approach channel, metres
export const KEEP = 0.5; // clearance to keep under the keel, metres
const TAU = Math.PI * 2, HIGH = 4.2, M2 = 12.42;
export const tide = (t) => 3 + 1.85 * Math.cos((TAU * (t - HIGH)) / M2) + 0.2 * Math.cos((TAU * (t - HIGH)) / (M2 / 2) + 0.6);
export const clearance = (t, draught) => CHANNEL + tide(t) - draught;
export const clock = (t) => {
  const m = Math.round((((t % 24) + 24) % 24) * 60) % 1440;
  return `${String(Math.floor(m / 60)).padStart(2, "0")}:${String(m % 60).padStart(2, "0")}`;
};
// The hours between `from` and `to` when a ship of this draught can use the channel.
export function windows(draught, from = 0, to = 24) {
  const out = [];
  let open = null;
  for (let i = 0; i <= (to - from) * 60; i++) {
    const t = from + i / 60, ok = clearance(t, draught) >= KEEP;
    if (ok && open === null) open = t;
    if (!ok && open !== null) { out.push([open, t]); open = null; }
  }
  if (open !== null) out.push([open, to]);
  return out;
}

export function fit(canvas) {
  const w = canvas.clientWidth, h = canvas.clientHeight, r = devicePixelRatio || 1;
  if (canvas.width !== Math.round(w * r) || canvas.height !== Math.round(h * r)) { canvas.width = Math.round(w * r); canvas.height = Math.round(h * r); }
  const g = canvas.getContext("2d");
  g.setTransform(r, 0, 0, r, 0, 0);
  g.clearRect(0, 0, w, h);
  return { g, w, h };
}

// The page's theme colours, for the canvases.
export const tone = (n) => getComputedStyle(document.documentElement).getPropertyValue(`--${n}`).trim();

// The tide curve, as SVG: water in shoal blue, slack water (when the level turns) in magenta, and
// the level a draught needs as a dashed line with the usable water filled darker.
export function drawTide(svg, { need = null, at = null, from = 0, to = 24, reveal = 1 } = {}) {
  const w = svg.clientWidth, h = svg.clientHeight;
  if (!w || !h) return;
  const x = (t) => +(((t - from) / (to - from)) * w).toFixed(1), y = (v) => +(h - 10 - (v / 5.4) * (h - 22)).toFixed(1);
  const step = (to - from) / Math.max(1, Math.round(w / 2.5)), end = from + (to - from) * reveal;
  const trace = (a, b) => { let d = ""; for (let t = a; t < b; t += step) d += `${d ? "L" : "M"}${x(t)} ${y(tide(t))}`; return `${d}${d ? "L" : "M"}${x(b)} ${y(tide(b))}`; };
  if (!svg.firstChild) svg.innerHTML = '<path class="tw"/><path class="tu"/><path class="tn"/><path class="tc"/><path class="ts"/><circle class="ta" r="5"/>';
  const [water, use, level, curve, slack, dot] = svg.children, set = (e, d) => { if (e.getAttribute("d") !== d) e.setAttribute("d", d); };
  // the parts of the curve above the needed level, closed along it: from one crossing to the next
  let used = "", run = null;
  if (need !== null) {
    const cross = (a, b) => { for (let i = 0; i < 20; i++) { const m = (a + b) / 2; (tide(m) > need) === (tide(a) > need) ? (a = m) : (b = m); } return b; };
    for (let t = from, p = from; ; p = t, t = Math.min(end, t + step)) {
      const over = tide(t) > need;
      if (over && run === null) run = t === from ? t : cross(p, t);
      if (run !== null && (!over || t >= end)) { const c = over ? end : cross(p, t); used += `${trace(run, c)}L${x(c)} ${y(need)}L${x(run)} ${y(need)}Z`; run = null; }
      if (t >= end) break;
    }
  }
  let turns = "";
  for (let t = from + step; t < end - step; t += step) if ((tide(t) - tide(t - step)) * (tide(t + step) - tide(t)) <= 0) { turns += trace(Math.max(from, t - 0.45), Math.min(end, t + 0.45)); t += 1; }
  const line = trace(from, end);
  set(curve, line); set(water, `${line}L${x(end)} ${h}L0 ${h}Z`); set(use, used); set(level, need === null ? "" : `M0 ${y(need)}H${w}`); set(slack, turns);
  dot.setAttribute("cx", at === null ? -20 : x(at)); dot.setAttribute("cy", at === null ? -20 : y(tide(at)));
}
