/**
 * Optional presentation layer for <domcast-player>, for demos people watch rather than inspect:
 *   - a smoothed pointer drawn from the recorded pointer events, with a press state;
 *   - a ripple on every recorded click;
 *   - an auto-zoom that eases onto each click (and the typing after it) and back out.
 * Everything is derived from the recording itself through the public API (`meta().clicks`,
 * `cursor()`, `onFrame`, `on("click")`), and the zoom is a pure function of time, so scrubbing
 * and seeking land on the same framing as playback. Shipped as its own bundle
 * (dist/studio.min.js); the core player and its size gate are untouched.
 *
 *   <script src="player.min.js"></script><script src="studio.min.js"></script>
 *   <domcast-player src="run.dcast" studio></domcast-player>     // or studio="cursor" (no zoom)
 *   // or: DomcastStudio.attachStudio(playerElement, { zoom: 1.6 })
 */
import type { DomcastPlayer } from "./types";

export interface StudioOptions {
  /** Draw the recorded pointer and click ripples (default true). */
  cursor?: boolean;
  /** Zoom factor at the action; 1 disables zoom (default 1.5). */
  zoom?: number;
}

const CSS = `.dcs-cursor{position:absolute;left:0;top:0;width:24px;height:24px;margin:-2px 0 0 -5px;pointer-events:none;z-index:6;will-change:transform;filter:drop-shadow(0 1px 1.5px rgba(0,0,0,.32))}
.dcs-cursor svg{display:block;width:100%;height:100%;transform-origin:5px 2px;transition:transform .12s cubic-bezier(.2,.7,.3,1)}
.dcs-cursor.down svg{transform:scale(.86)}
.dcs-ripple{position:absolute;left:0;top:0;width:34px;height:34px;margin:-17px 0 0 -17px;border-radius:50%;pointer-events:none;z-index:5;background:rgba(0,0,0,.14);transform:scale(.3);opacity:.9;animation:dcs-ripple .45s ease-out forwards}
@keyframes dcs-ripple{to{transform:scale(1);opacity:0}}
@media (prefers-reduced-motion:reduce){.dcs-ripple{animation-duration:.01s}}`;

const ARROW =
  '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M5.5 2.5v16.2l3.9-3.7 2.6 6.1 2.9-1.2-2.6-6h5.6z" fill="#000" stroke="#fff" stroke-width="1.5" stroke-linejoin="round"/></svg>';

const ease = (x: number) => (x <= 0 ? 0 : x >= 1 ? 1 : x < 0.5 ? 4 * x * x * x : 1 - Math.pow(-2 * x + 2, 3) / 2);

interface Shot { from: number; to: number; x: number; y: number }

// Zoom shots: one per click, opening a little before it and holding through what follows
// (typing, the page reacting). Shots that would nearly touch are merged into one, panning
// between their points, so the camera doesn't pump in and out.
function plan(clicks: { ms: number; x: number; y: number }[], dur: number): Shot[] {
  const IN = 700, HOLD = 2200, GAP = 900;
  const shots: Shot[] = [];
  for (const c of clicks) {
    const s = { from: Math.max(0, c.ms - IN), to: Math.min(dur, c.ms + HOLD), x: c.x, y: c.y };
    const last = shots[shots.length - 1] as (Shot & { pts?: { ms: number; x: number; y: number }[] }) | undefined;
    if (last && s.from - last.to < GAP) {
      last.to = Math.max(last.to, s.to);
      (last.pts ??= [{ ms: last.from + IN, x: last.x, y: last.y }]).push({ ms: c.ms, x: c.x, y: c.y });
    } else shots.push(s);
  }
  return shots;
}

export function attachStudio(el: HTMLElement & { player: DomcastPlayer | null }, opts: StudioOptions = {}): () => void {
  const p = el.player;
  const stage = el.shadowRoot?.querySelector<HTMLElement>(".stage");
  if (!p || !stage) return () => {};
  const root = el.shadowRoot!;
  if (!root.querySelector("style[data-dcs]")) {
    const st = document.createElement("style");
    st.setAttribute("data-dcs", "");
    st.textContent = CSS;
    root.append(st);
  }
  const reduce = typeof matchMedia === "function" && matchMedia("(prefers-reduced-motion: reduce)").matches;
  const meta = p.meta();
  const vw = meta.viewport.w, vh = meta.viewport.h;
  const Z = reduce ? 1 : opts.zoom ?? 1.5;
  const shots = Z > 1 ? plan(meta.clicks.filter((c) => c.x || c.y), meta.durationMs) : [];

  // The stage is scaled to fit (contain); map recorded viewport px to stage px.
  const fit = () => {
    const W = stage.clientWidth, H = stage.clientHeight;
    const s = Math.min(W / vw, H / vh);
    return { W, H, s, ox: (W - vw * s) / 2, oy: (H - vh * s) / 2 };
  };

  // Camera at time t: scale and the stage point to centre, eased in and out of each shot.
  const camera = (t: number) => {
    for (const sh of shots as (Shot & { pts?: { ms: number; x: number; y: number }[] })[]) {
      if (t < sh.from || t > sh.to) continue;
      const k = ease(Math.min((t - sh.from) / 650, (sh.to - t) / 750, 1));
      let x = sh.x, y = sh.y;
      if (sh.pts) {
        // pan between merged points: each move eases over the 650 ms before the next click
        x = sh.pts[0].x; y = sh.pts[0].y;
        for (let i = 1; i < sh.pts.length; i++) {
          const a = sh.pts[i - 1], b = sh.pts[i];
          if (t >= b.ms) { x = b.x; y = b.y; continue; }
          const u = ease((t - (b.ms - 650)) / 650);
          x = a.x + (b.x - a.x) * u;
          y = a.y + (b.y - a.y) * u;
          break;
        }
      }
      return { z: 1 + (Z - 1) * k, x, y, k };
    }
    return { z: 1, x: vw / 2, y: vh / 2, k: 0 };
  };

  const applyCamera = (t: number) => {
    if (Z <= 1) return;
    const f = fit();
    const c = camera(t);
    // point to bring toward the centre, in stage px; blend from centre as the zoom eases in
    const px = f.ox + c.x * f.s, py = f.oy + c.y * f.s;
    const cx = f.W / 2 + (px - f.W / 2) * c.k, cy = f.H / 2 + (py - f.H / 2) * c.k;
    let tx = f.W / 2 - cx * c.z, ty = f.H / 2 - cy * c.z;
    tx = Math.min(0, Math.max(f.W - f.W * c.z, tx));
    ty = Math.min(0, Math.max(f.H - f.H * c.z, ty));
    stage.style.transformOrigin = "0 0";
    stage.style.transform = c.z === 1 ? "" : `translate(${tx.toFixed(2)}px,${ty.toFixed(2)}px) scale(${c.z.toFixed(4)})`;
  };

  // Pointer: a pure function of playback time, drawn from the recording's own pointer samples
  // (doc().events "ptr"). Between two samples it follows a centripetal Catmull-Rom curve through
  // the neighbouring samples with eased timing, so sparse or bursty samples read as one smooth
  // movement; a long pause holds still and the move happens in its last 450 ms. Seeking lands on
  // the exact position, so there are no jumps to smooth over. Falls back to cursor() if the player
  // doesn't expose doc().
  type S = { t: number; x: number; y: number; down: boolean };
  const samples: S[] = [];
  {
    const d = (p as unknown as { doc?: () => { events: [number, string, any][] } }).doc?.();
    let down = false;
    for (const ev of d?.events || []) {
      if (ev[1] !== "ptr") continue;
      const q = ev[2];
      if (q.k === "d") down = true;
      if (q.k === "u" || q.k === "c") down = false;
      if (!q.x && !q.y) continue; // (0,0) is "no pointer yet", not a position
      const last = samples[samples.length - 1];
      if (last && ev[0] - last.t < 4) { last.x = q.x; last.y = q.y; last.down = down; continue; }
      samples.push({ t: ev[0], x: q.x, y: q.y, down });
    }
  }
  const smooth = (u: number) => u * u * (3 - 2 * u);
  const cr = (p0: number, p1: number, p2: number, p3: number, u: number) => {
    const u2 = u * u, u3 = u2 * u;
    return 0.5 * (2 * p1 + (-p0 + p2) * u + (2 * p0 - 5 * p1 + 4 * p2 - p3) * u2 + (-p0 + 3 * p1 - 3 * p2 + p3) * u3);
  };
  const at = (t: number): { x: number; y: number; down: boolean } | null => {
    if (!samples.length) {
      const c = p.cursor();
      return c.x || c.y ? { x: c.x, y: c.y, down: c.down } : null;
    }
    if (t < samples[0].t) return null;
    let lo = 0, hi = samples.length - 1;
    while (lo < hi) { const m = (lo + hi + 1) >> 1; if (samples[m].t <= t) lo = m; else hi = m - 1; }
    const a = samples[lo], b = samples[lo + 1];
    if (!b) return a;
    const span = b.t - a.t, move = Math.min(span, 450);
    const u0 = (t - (b.t - move)) / move;
    if (u0 <= 0) return a;
    const u = smooth(Math.min(1, u0));
    const a0 = samples[lo - 1] || a, b1 = samples[lo + 2] || b;
    return { x: cr(a0.x, a.x, b.x, b1.x, u), y: cr(a0.y, a.y, b.y, b1.y, u), down: a.down };
  };
  let cursorEl: HTMLDivElement | null = null;
  const draw = (ms: number) => {
    if (!cursorEl) return;
    const c = at(ms);
    if (!c) { cursorEl.style.opacity = "0"; return; }
    const f = fit();
    cursorEl.style.transform = `translate(${(f.ox + c.x * f.s).toFixed(2)}px,${(f.oy + c.y * f.s).toFixed(2)}px)`;
    cursorEl.classList.toggle("down", c.down);
    cursorEl.style.opacity = "1";
  };
  if (opts.cursor !== false) {
    cursorEl = document.createElement("div");
    cursorEl.className = "dcs-cursor";
    cursorEl.innerHTML = ARROW;
    cursorEl.style.opacity = "0";
    stage.append(cursorEl);
  }

  const offFrame = p.onFrame((ms) => {
    draw(ms);
    applyCamera(ms);
  });
  const offClick = opts.cursor === false ? () => {} : p.on("click", (e) => {
    const f = fit();
    const r = document.createElement("div");
    r.className = "dcs-ripple";
    r.style.left = `${f.ox + e.x * f.s}px`;
    r.style.top = `${f.oy + e.y * f.s}px`;
    stage.append(r);
    r.addEventListener("animationend", () => r.remove());
  });
  applyCamera(0);

  return () => {
    offFrame();
    offClick();
    cursorEl?.remove();
    stage.style.transform = "";
  };
}

type PlayerElement = HTMLElement & { player: DomcastPlayer | null };

/** Attach to every <domcast-player studio> (now and later), and again on each new src. */
function auto() {
  const seen = new WeakSet<Element>();
  const hook = (el: PlayerElement) => {
    if (seen.has(el)) return;
    seen.add(el);
    let detach: (() => void) | null = null;
    const on = () => {
      detach?.();
      const v = el.getAttribute("studio") || "";
      detach = el.hasAttribute("studio") ? attachStudio(el, { zoom: v === "cursor" ? 1 : Number(v) || undefined }) : null;
    };
    el.addEventListener("load", on);
    if (el.player) on();
  };
  const scan = () => document.querySelectorAll<PlayerElement>("domcast-player[studio]").forEach(hook);
  scan();
  new MutationObserver(scan).observe(document.documentElement, { subtree: true, childList: true, attributes: true, attributeFilter: ["studio"] });
}

if (typeof document !== "undefined") {
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", auto, { once: true });
  else auto();
}
