// Only in the `--session` build, which domcast's streaming demo uses: the same session twice.
// Recording: real input drives the page, and this keeps a log of what arrived and when.
// Playing: `play(log)` gives the page the same input at the same times, as synthetic events.
// Synthetic input can't set :hover or :focus, so both runs mark them with classes too (the build
// makes every `:hover` rule match `.hov` and every `:focus` rule match `.foc`).
const q = new URLSearchParams(location.search), playing = q.has("play");
const log = [];
const now = () => performance.timeOrigin + performance.now();
const where = (e) => { const p = []; for (; e && e !== document.documentElement; e = e.parentElement) p.unshift(`${e.localName}:nth-child(${[...e.parentElement.children].indexOf(e) + 1})`); return p.join(">"); };
let over = [];
function hover(x, y) {
  const next = []; for (let e = document.elementFromPoint(x, y); e; e = e.parentElement) next.push(e);
  for (const e of over) if (!next.includes(e)) { e.classList.remove("hov"); if (playing) e.dispatchEvent(new PointerEvent("pointerleave", { clientX: x, clientY: y })); }
  for (const e of next) if (!over.includes(e)) { if (e.localName !== "html" && e.localName !== "body") e.classList.add("hov"); if (playing) e.dispatchEvent(new PointerEvent("pointerenter", { clientX: x, clientY: y })); }
  over = next;
}
const mark = (e) => { document.querySelectorAll(".foc").forEach((o) => o !== e && o.classList.remove("foc")); e?.classList.add("foc"); };
if (playing) { HTMLElement.prototype.focus = function () { mark(this); }; HTMLElement.prototype.blur = function () { this.classList.remove("foc"); }; }
else {
  for (const k of ["pointermove", "pointerdown", "pointerup"]) addEventListener(k, (e) => { log.push([now(), k[7] , Math.round(e.clientX * 10) / 10, Math.round(e.clientY * 10) / 10]); if (k === "pointermove") hover(e.clientX, e.clientY); }, true);
  addEventListener("keydown", (e) => log.push([now(), "key", e.key]), true);
  addEventListener("input", (e) => log.push([now(), "val", where(e.target), e.target.value]), true);
  addEventListener("focusin", (e) => mark(e.target), true); addEventListener("focusout", () => mark(null), true);
}
function play(entries, t0, onPointer) { // t0: the log's own time of moment 0. Returns a function (ms) that runs everything due.
  let i = 0, held = null;
  return (ms) => {
    for (; i < entries.length && entries[i][0] - t0 <= ms; i++) {
      const [, k, a, b] = entries[i], o = { bubbles: true, cancelable: true, clientX: a, clientY: b, pointerId: 1, isPrimary: true, view: window };
      if (k === "key") { (document.querySelector(".foc") || document.body).dispatchEvent(new KeyboardEvent("keydown", { key: a, bubbles: true, cancelable: true })); continue; }
      if (k === "val") { const e = document.querySelector(a); if (e) { e.value = b; e.dispatchEvent(new Event("input", { bubbles: true })); } continue; }
      const at = held || document.elementFromPoint(a, b) || document.body;
      if (k === "m") { at.dispatchEvent(new PointerEvent("pointermove", o)); hover(a, b); }
      if (k === "d") { held = at; at.dispatchEvent(new PointerEvent("pointerdown", o)); const f = at.closest("input, button"); if (f) mark(f); }
      if (k === "u") { at.dispatchEvent(new PointerEvent("pointerup", o)); held = null; const c = document.elementFromPoint(a, b); if (c && at.contains(c) || c?.contains(at)) (at.closest("button, a, input, [data-row], [data-sort], label") || at).click?.(); }
      onPointer(a, b, k);
    }
    return i < entries.length;
  };
}
window.slackwater = { log, play };
if (playing) parent.postMessage("slackwater:ready", location.origin);
