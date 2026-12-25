/**
 * Click-through (`<domcast-player steps>`, `@domcast/react`): the recording plays up to just before each recorded
 * click and waits there with the clicked element highlighted; clicking it plays on to the next.
 * `steps.min.js` (its own bundle: the core pays only for loading it), next to player.min.js.
 *
 * Everything follows from the player's own time: a stop is a time, "waiting" is being paused on
 * one. So the element's own controls, seeks from the host page and these buttons can't disagree.
 */
import type { DomcastPlayer, NavPayload, PtrPayload } from "./types";

export interface Step {
  /** Where playback waits: just before the press. */
  at: number;
  /** When the recorded click is over (after it, text belongs to the next step). */
  end: number;
  nodeId?: number;
  label?: string;
  text?: string;
  ptr: PtrPayload;
}

/** `detail` of the element's `step` event: it now waits at step `index` (from 0) of `count`. */
export interface StepDetail {
  index: number;
  count: number;
  ms: number;
  nodeId?: number;
  text?: string;
}

/** Presses this close are one gesture (a double click); a click follows its release within it. */
const SOON = 500;

/**
 * The steps of a recording: one per click, starting at its press (a slider's drag plays after the
 * stop, not before it). A press whose page navigated away before the click was read counts too; a
 * drag that ends in no click does not. A step's text is the last annotation, or else the last marker
 * label, after the previous click and up to this one.
 */
export function stepsOf(player: DomcastPlayer): Step[] {
  const doc = player.doc();
  const steps: Step[] = [];
  let press: { t: number; p: PtrPayload; up?: number; moved?: boolean } | null = null;
  let click: { t: number; p: PtrPayload } | null = null;
  const add = (from: number, end: number, p: PtrPayload) => {
    const last = steps[steps.length - 1];
    if (last && from - last.end < SOON && last.nodeId === p.id && last.ptr.epoch === p.epoch) last.end = end;
    else steps.push({ at: Math.max(0, from - 1, last ? last.at + 1 : 0), end, nodeId: p.id, label: p.label, ptr: p });
  };
  for (const [t, code, payload] of doc.events) {
    if (code === "nav" && (payload as NavPayload).kind === "load") {
      if (press && !press.moved) add(press.t, press.t, press.p);
      press = null;
    }
    if (code !== "ptr") continue;
    const p = payload as PtrPayload;
    if (p.k === "d") press = { t, p };
    else if (p.k === "u" && press) press.up = t;
    else if (p.k === "m" && press?.up !== undefined) press.moved = true;
    else if (p.k === "c") {
      // A label's click is followed at once by its input's, at the same point: one click.
      if (click && t - click.t < 50 && p.x === click.p.x && p.y === click.p.y) steps[steps.length - 1].end = t;
      else if (press && t - (press.up ?? t) < SOON) add(press.t, t, press.p);
      else add(t, t, p); // from the keyboard: no press
      click = { t, p };
      press = null;
    }
  }
  const notes = (doc.annotations || []).map((a) => ({ t: a.t, text: a.text }));
  const marks = player.meta().markers.map((m) => ({ t: m.ms, text: m.label }));
  let from = -1;
  for (const s of steps) {
    // `inspect` prints a click's time to 10 ms: an annotation made at that time is this click's.
    const to = s.end + 10;
    const last = (list: { t: number; text?: string }[]) => list.filter((n) => n.text && n.t > from && n.t <= to).sort((a, b) => a.t - b.t).pop()?.text;
    s.text = last(notes) || last(marks);
    from = to;
  }
  return steps;
}

type Box = { l: number; t: number; r: number; b: number };
const box = (r: DOMRect): Box => ({ l: r.left, t: r.top, r: r.right, b: r.bottom });
const cut = (a: Box, b: Box): Box => ({ l: Math.max(a.l, b.l), t: Math.max(a.t, b.t), r: Math.min(a.r, b.r), b: Math.min(a.b, b.b) });
const holds = (a: Box, x: number, y: number) => x >= a.l - 1 && x <= a.r + 1 && y >= a.t - 1 && y <= a.b + 1;

const CONTROL = "a,button,input,select,textarea,label,summary,[role=button],[role=link],[role=tab],[role=menuitem],[role=option],[role=checkbox],[role=radio],[role=switch]";

/** The part of the clicked element that can be seen, in recorded viewport px: the control it is in
 *  (an icon's button), cut by its scrollers and frames; the clicked point where that says nothing
 *  (a click on the page itself, an element that isn't there); null if there is no point either. */
function target(player: DomcastPlayer, s: Step): Box | null {
  const { w, h } = player.meta().viewport;
  const view = { l: 0, t: 0, r: w, b: h };
  const { x, y, tx, ty } = s.ptr;
  const node = s.nodeId === undefined ? null : player.node(s.nodeId);
  const el = (node?.nodeType === 1 ? node : node?.parentElement) as Element | null | undefined;
  for (const e of el ? [el.closest(CONTROL), el] : []) {
    if (!e || /^(html|body|iframe)$/.test(e.localName)) continue;
    const own = el!.getBoundingClientRect();
    // The clicked point, from the element's own box (it may have moved since: an edited file).
    let px = own.left + (tx ?? 0.5) * own.width;
    let py = own.top + (ty ?? 0.5) * own.height;
    let b = box(e.getBoundingClientRect());
    let fixed = false;
    for (let n: Element | null = e; n; ) {
      const win: Window | null = n.ownerDocument.defaultView;
      if (!win) break;
      const cs = win.getComputedStyle(n);
      if (n !== e && !fixed && cs.overflow !== "visible" && n !== n.ownerDocument.documentElement && n !== n.ownerDocument.body) {
        const c = cut(b, box(n.getBoundingClientRect()));
        if (holds(c, px, py)) b = c;
      }
      fixed ||= cs.position === "fixed";
      const up: Element | null = n.assignedSlot || n.parentElement || (n.getRootNode() as ShadowRoot).host || null;
      const frame: Element | null = up ? null : win.frameElement;
      if (frame && frame.ownerDocument !== document) {
        // Out of a recorded iframe: into its owner's coordinates.
        const f = frame.getBoundingClientRect();
        const fs = frame.ownerDocument.defaultView!.getComputedStyle(frame);
        const dx = f.left + frame.clientLeft + parseFloat(fs.paddingLeft);
        const dy = f.top + frame.clientTop + parseFloat(fs.paddingTop);
        b = cut({ l: b.l + dx, t: b.t + dy, r: b.r + dx, b: b.b + dy }, box(f));
        px += dx;
        py += dy;
        fixed = false;
      }
      n = up || (frame && frame.ownerDocument !== document ? frame : null);
    }
    b = cut(b, view);
    // Half the page lit says nothing about where to click.
    if (b.r - b.l > 1 && b.b - b.t > 1 && (b.r - b.l) * (b.b - b.t) < (w * h) / 2) return b;
  }
  return x || y ? cut({ l: x - 20, t: y - 20, r: x + 20, b: y + 20 }, view) : null;
}

// The page's own styles reach this where the player is not in a shadow root (`all:unset`).
const CSS = `.dcst{position:absolute;inset:0;z-index:7;overflow:hidden}
.dcst .hot{all:unset;position:absolute;border-radius:6px;cursor:pointer;opacity:0;pointer-events:none;touch-action:manipulation;transition:opacity .15s;box-shadow:0 0 0 2px #fff,0 0 0 4px #2563eb,0 0 0 9999px rgba(10,12,18,.3)}
.dcst .hot,.dcst .hot:hover{background:transparent}
.dcst .hot.on{opacity:1;pointer-events:auto}
.dcst .hot::before{content:"";position:absolute;inset:-9px}
.dcst .hot::after{content:"";position:absolute;inset:-4px;border-radius:9px;border:2px solid #2563eb;animation:dcst 1.8s ease-out infinite}
.dcst .hot:focus-visible{outline:3px solid #facc15;outline-offset:5px}
.dcst .hot.hint{box-shadow:0 0 0 2px #fff,0 0 0 9px #2563eb,0 0 0 9999px rgba(10,12,18,.45)}
.dcst .tip{position:absolute;box-sizing:border-box;width:max-content;max-width:min(280px,100% - 16px);padding:8px 12px;border-radius:6px;background:#111318;color:#f4f5f7;font:13px/1.4 ui-sans-serif,system-ui,-apple-system,sans-serif;overflow-wrap:anywhere;pointer-events:none;box-shadow:0 4px 16px rgba(0,0,0,.3)}
.stage:has(>.dcst.on) .dcs-cursor{visibility:hidden}
.dcst-bar{position:relative;z-index:8;flex:none;display:flex;align-items:center;justify-content:space-between;gap:8px;padding:6px 10px;border-top:1px solid #262b38;background:#161922;font:12px/1.4 ui-sans-serif,system-ui,-apple-system,sans-serif;user-select:none;-webkit-user-select:none}
.dcst-bar button{all:unset;height:32px;padding:0 12px;border-radius:4px;color:#e5e8ef;line-height:32px;cursor:pointer}
.dcst-bar button:hover{background:#252a37}
.dcst-bar button:focus-visible{outline:2px solid #60a5fa;outline-offset:1px}
.dcst-bar button.next{background:#2563eb;color:#fff}
.dcst-bar button.next:hover{background:#1d4ed8}
.dcst-bar button.hint{outline:2px solid #93c5fd;outline-offset:2px}
.dcst-bar button[aria-disabled=true]{opacity:.4;cursor:default}
.dcst-bar .n{color:#aeb6c4;white-space:nowrap;font-variant-numeric:tabular-nums}
.dcst-sr{position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%)}
@keyframes dcst{0%{transform:scale(1);opacity:.8}70%,100%{transform:scale(1.06);opacity:0}}
@media(prefers-reduced-motion:reduce){.dcst *{transition:none!important}.dcst .hot::after{animation:none}}`;

/** Makes a player click-through: `p`, mounted in `stage`, in the element `el` (by default a loaded
 *  `<domcast-player>`'s own). The step bar goes after the stage. `el` gets `step` (StepDetail) when
 *  it waits at a step and `finish` at the end. Returns an undo. */
export function attachSteps(
  el: HTMLElement & { player?: DomcastPlayer | null },
  p = el.player,
  stage = el.shadowRoot?.querySelector<HTMLElement>(".stage"),
): () => void {
  if (!p || !stage) return () => {};
  if ("liveStats" in p) {
    console.error("domcast: steps needs a recording, not a live stream");
    return () => {};
  }
  const steps = stepsOf(p);
  const count = steps.length;
  if (!count) console.warn("domcast: steps: this recording has no clicks; it plays through");
  const events = p.doc().events;
  const dur = p.meta().durationMs || events[events.length - 1]?.[0] || 0;
  const still = matchMedia("(prefers-reduced-motion: reduce)");

  const layer = document.createElement("div");
  layer.className = "dcst";
  layer.innerHTML = `<style>${CSS}</style><button type="button" class="hot" tabindex="-1"></button><div class="tip" aria-hidden="true" hidden></div>`;
  const bar = document.createElement("div");
  bar.className = "dcst-bar";
  bar.setAttribute("role", "group");
  bar.setAttribute("aria-label", "Steps");
  bar.innerHTML = `<button type="button" class="back">Back</button><span class="n" aria-hidden="true"></span><span class="dcst-sr" role="status"></span><button type="button" class="next"></button>`;
  const q = <T extends HTMLElement>(from: HTMLElement, sel: string) => from.querySelector<T>(sel)!;
  const hot = q<HTMLButtonElement>(layer, ".hot");
  const tip = q(layer, ".tip");
  const back = q<HTMLButtonElement>(bar, ".back");
  const next = q<HTMLButtonElement>(bar, ".next");
  stage.append(layer);
  stage.after(bar);

  let now = 0;
  let playing = false;
  /** What was last announced: a step it waits at, `count` for the end, -1 for neither. */
  let shown = -1;
  let since = 0;
  let gone = false;

  const place = (s: Step): void => {
    const b = target(p, s);
    const page = p.rect("html");
    hot.classList.toggle("on", !!(b && page?.w));
    const W = layer.clientWidth;
    const H = layer.clientHeight;
    let at = { l: W / 2, t: H / 2, r: W / 2, b: H / 2 };
    if (b && page?.w) {
      const k = page.screen.w / page.w;
      const x = page.screen.x - page.x * k;
      const y = page.screen.y - page.y * k;
      at = { l: x + b.l * k - 3, t: y + b.t * k - 3, r: x + b.r * k + 3, b: y + b.b * k + 3 };
      hot.style.cssText = `left:${at.l}px;top:${at.t}px;width:${at.r - at.l}px;height:${at.b - at.t}px`;
    }
    tip.hidden = !s.text;
    tip.textContent = s.text || "";
    const w = tip.offsetWidth;
    const h = tip.offsetHeight;
    // Below the element, else above it, else over the bottom of the page.
    const top = at.b + 14 + h < H ? at.b + 14 : at.t - 14 - h > 0 ? at.t - 14 - h : H - h - 8;
    tip.style.left = `${Math.max(8, Math.min(W - w - 8, (at.l + at.r - w) / 2))}px`;
    tip.style.top = `${Math.max(8, top)}px`;
  };

  const render = (): void => {
    if (gone) return;
    const k = steps.findIndex((s) => s.at >= now);
    const i = k < 0 ? count : k;
    const end = !playing && now >= dur;
    const s = !playing && !end && steps[i]?.at === now ? steps[i] : null;
    layer.classList.toggle("on", !!s);
    hot.classList.toggle("on", !!s);
    hot.tabIndex = s ? 0 : -1;
    tip.hidden = !s;
    if (s) place(s);
    back.setAttribute("aria-disabled", String(!steps.some((o) => o.at < now)));
    next.textContent = end ? "Restart" : "Next";
    q(bar, ".n").textContent = count ? `${Math.min(i + 1, count)} / ${count}` : "";
    const is = s ? i : end ? count : -1;
    if (is === shown) return;
    shown = is;
    since = performance.now();
    if (s) {
      const detail: StepDetail = { index: i, count, ms: s.at, nodeId: s.nodeId, text: s.text };
      hot.setAttribute("aria-label", s.text || (s.label ? `Click “${s.label}”` : "Click here"));
      q(bar, "[role=status]").textContent = `Step ${i + 1} of ${count}${s.text ? `: ${s.text}` : ""}`;
      el.dispatchEvent(new CustomEvent("step", { detail }));
    } else if (end) {
      q(bar, "[role=status]").textContent = "End of the demo";
      el.dispatchEvent(new CustomEvent("finish", { detail: { count } }));
    }
  };
  /** Once the frame is complete its layout is final: place again. A frame that can't be completed
   *  is said, and the visitor can still go on. */
  const settled = (done: Promise<void>): void =>
    void done.catch((e) => {
      playing = false;
      if (!gone) console.error(e);
    }).then(render);

  const nextStop = (): number => steps.find((s) => s.at > now)?.at ?? dur;
  const jump = (ms: number): void => {
    p.pause();
    settled(p.seek(ms));
  };
  const forward = (): void => {
    if (now >= dur && !playing) now = 0;
    // Pressed while it plays: finish this step now. Reduced motion: no playback, just the steps.
    if (playing || still.matches) jump(nextStop());
    else p.play();
  };
  const backward = (): void => {
    const s = steps.filter((o) => o.at < now).pop();
    if (s) jump(s.at);
  };
  const hint = (): void => {
    if (shown < 0 || shown >= count) return;
    const it = hot.classList.contains("on") ? hot : next;
    it.classList.add("hint");
    setTimeout(() => it.classList.remove("hint"), 450);
  };

  // The layer covers the replay: every click is caught here, none reaches the recorded page.
  layer.addEventListener("click", (e) => {
    if (e.target !== hot) hint();
    // The second half of a double click isn't the next step's click.
    else if (shown >= 0 && !(e.detail > 1 && performance.now() - since < 400)) forward();
  });
  next.addEventListener("click", forward);
  back.addEventListener("click", backward);
  const onKey = (e: KeyboardEvent): void => {
    const own = e.composedPath()[0] as HTMLElement;
    const button = layer.contains(own) || bar.contains(own);
    if (button && (e.key === " " || e.key === "Enter")) {
      e.stopImmediatePropagation(); // Space is the button's here, not the element's play/pause
      if (e.repeat) e.preventDefault(); // a held key is one click
    }
    const arrow = e.key === "ArrowRight" ? forward : e.key === "ArrowLeft" ? backward : null;
    if (!arrow || own.localName === "input" || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
    e.preventDefault();
    if (!e.repeat) arrow();
  };
  el.addEventListener("keydown", onKey, true);

  // Whoever starts playback, it ends at the next stop.
  const arm = (): void => settled(p.playUntil(nextStop()));
  const offs = [
    p.on("time", ({ ms, from }) => {
      now = ms;
      if (from !== undefined) return;
      if (playing) arm(); // a seek while it plays
      else render();
    }),
    p.on("state", (s) => {
      const began = s.playing && !playing;
      now = s.ms;
      playing = s.playing;
      if (began) arm();
      render();
    }),
  ];
  const resized = new ResizeObserver(render);
  resized.observe(stage);

  p.pause();
  render();
  forward();

  return () => {
    gone = true;
    for (const off of offs) off();
    resized.disconnect();
    el.removeEventListener("keydown", onKey, true);
    layer.remove();
    bar.remove();
  };
}

(globalThis as { domcastSteps?: { attachSteps: typeof attachSteps } }).domcastSteps = { attachSteps };
