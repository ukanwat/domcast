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

const CSS = `.dcs-cursor{position:absolute;left:0;top:0;width:44px;height:44px;margin:-4px 0 0 -6px;pointer-events:none;z-index:6;will-change:transform;filter:drop-shadow(0 3px 6px rgba(0,0,0,.35))}
.dcs-cursor svg{display:block;width:100%;height:100%;transform-origin:6px 4px;transition:transform .14s cubic-bezier(.2,.7,.3,1)}
.dcs-cursor.down svg{transform:scale(.8)}
.dcs-ripple{position:absolute;left:0;top:0;width:96px;height:96px;margin:-48px 0 0 -48px;border-radius:50%;pointer-events:none;z-index:5;border:4px solid var(--dcs-accent,#ff5b1f);background:color-mix(in srgb,var(--dcs-accent,#ff5b1f) 28%,transparent);transform:scale(.15);opacity:1;animation:dcs-ripple .75s cubic-bezier(.2,.7,.3,1) forwards}
@keyframes dcs-ripple{60%{opacity:.9}to{transform:scale(1);opacity:0}}
@media (prefers-reduced-motion:reduce){.dcs-ripple{animation-duration:.01s}}`;

const ARROW =
  '<svg viewBox="0 0 44 44" aria-hidden="true"><path d="M6 4v31.5l8.4-8 5.4 12.6 5.6-2.4-5.3-12.4H32z" fill="#0b0b0c" stroke="#fff" stroke-width="2.6" stroke-linejoin="round"/></svg>';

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

  // Pointer: follows the recorded position with a critically damped spring, so sparse samples
  // read as one continuous movement; time jumps (seek, loop) snap instead of sliding.
  let cursorEl: HTMLDivElement | null = null;
  let pos = { x: -100, y: -100 }, vel = { x: 0, y: 0 }, lastMs = -1, lastWall = 0, raf = 0;
  // Map the recorded pointer (viewport px) with our own, untransformed fit: cursor().screen is
  // measured from the stage's on-screen box, which already includes the zoom transform, and the
  // pointer is drawn inside that transformed stage, so using it would scale twice.
  const target = () => {
    const c = p.cursor(), f = fit();
    return { x: f.ox + c.x * f.s, y: f.oy + c.y * f.s, down: c.down, seen: c.x !== 0 || c.y !== 0 };
  };
  if (opts.cursor !== false) {
    cursorEl = document.createElement("div");
    cursorEl.className = "dcs-cursor";
    cursorEl.innerHTML = ARROW;
    cursorEl.style.opacity = "0";
    stage.append(cursorEl);
    const step = (wall: number) => {
      raf = requestAnimationFrame(step);
      const tg = target();
      const dt = Math.min(0.05, (wall - (lastWall || wall)) / 1000);
      lastWall = wall;
      if (reduce || pos.x < -50) { pos = { x: tg.x, y: tg.y }; vel = { x: 0, y: 0 }; }
      else {
        const w = 2 * Math.PI * 4.2; // ~240 ms settle
        for (const a of ["x", "y"] as const) {
          const acc = w * w * (tg[a] - pos[a]) - 2 * w * vel[a];
          vel[a] += acc * dt;
          pos[a] += vel[a] * dt;
        }
      }
      cursorEl!.style.transform = `translate(${pos.x.toFixed(1)}px,${pos.y.toFixed(1)}px)`;
      cursorEl!.classList.toggle("down", tg.down);
      cursorEl!.style.opacity = tg.seen ? "1" : "0";
    };
    raf = requestAnimationFrame(step);
  }

  const offFrame = p.onFrame((ms) => {
    if (lastMs >= 0 && Math.abs(ms - lastMs) > 400) {
      const tg = target();
      pos = { x: tg.x, y: tg.y };
      vel = { x: 0, y: 0 };
    }
    lastMs = ms;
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
    cancelAnimationFrame(raf);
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
