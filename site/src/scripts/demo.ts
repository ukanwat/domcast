// The product demo: a guided demo that plays by itself and that you can drive, on a real recording
// (rec/pricing-tour.dcast, made by recordings/demo.cjs) in the real player:
//   - the steps are the file's marks, and their labels are the tooltips;
//   - each step stops just before the recorded click that follows its mark, with the clicked
//     element lit (its box is measured in the replay) and the camera on it;
//   - going on plays the recording up to the next step, so everything that moves was recorded.
// It moves on by itself, waits while the pointer is over it, and hands over at the first click.
import { rectOf } from "./ops";

type Player = {
  seek(ms: number): Promise<void>;
  pause(): void;
  playUntil(ms: number): Promise<void>;
  meta(): { durationMs: number; viewport: { w: number; h: number }; clicks: { ms: number; x: number; y: number; nodeId?: number }[]; markers: { ms: number; name: string; label?: string }[] };
  onFrame(fn: (ms: number, ctx: { byId: (id: number) => Node | null }) => void): () => void;
};
type PlayerEl = HTMLElement & { player: Player | null };
type Step = { label: string; at: number; x: number; y: number; nodeId?: number };
type Cam = { z: number; x: number; y: number };

const STAY = 3400, MOVE = 950;
const wait = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

export function mountDemo(screen: HTMLElement, base: string) {
  const root = screen.closest("section")!;
  const $ = <T extends HTMLElement = HTMLElement>(s: string) => root.querySelector<T>(s)!;
  const el = $<PlayerEl>("#demo domcast-player"), cam = $(".demo-cam"), hole = $(".demo-hole"), spot = $<HTMLButtonElement>(".demo-spot");
  const tip = $(".demo-tip"), textEl = $("[data-demo-text]"), nEl = $("[data-demo-n]"), pane = $('[data-pane="agent"]'), nameEl = $("[data-demo-name]");
  const back = $<HTMLButtonElement>("[data-demo-back]"), next = $<HTMLButtonElement>("[data-demo-next]"), auto = $<HTMLButtonElement>("[data-demo-auto]");
  const bars = [...root.querySelectorAll<HTMLButtonElement>("[data-demo-bar]")], tabs = [...root.querySelectorAll<HTMLButtonElement>("[data-demo-tab]")];
  const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;

  let p: Player | null = null, steps: Step[] = [], i = 0, file = "", token = 0, byId: ((id: number) => Node | null) | null = null;
  let waiting = false, visible = false, hover = false, running = !reduce, spent = 0, last = 0;

  // ---- camera ----
  let view: Cam = { z: 1, x: 640, y: 400 };
  const unit = () => screen.clientWidth / p!.meta().viewport.w;
  function shift(c: Cam) { // the camera's offset in screen px, kept inside the page
    const W = screen.clientWidth, H = screen.clientHeight, s = unit() * c.z;
    return { s, tx: Math.min(0, Math.max(W - W * c.z, W / 2 - c.x * s)), ty: Math.min(0, Math.max(H - H * c.z, H / 2 - c.y * s)) };
  }
  function look(c: Cam) {
    view = c;
    const { tx, ty } = shift(c);
    cam.style.transform = `translate(${tx.toFixed(1)}px, ${ty.toFixed(1)}px) scale(${c.z.toFixed(3)})`;
    cam.style.setProperty("--z", String(c.z));
  }
  const wide = (): Cam => { const v = p!.meta().viewport; return { z: 1, x: v.w / 2, y: v.h / 2 }; };
  const target = (s: Step) => {
    const v = p!.meta().viewport, r = s.nodeId && byId ? rectOf(byId(s.nodeId)) : null;
    return r && r.width > 4 && r.height > 4 && r.width < v.w * 0.9 ? r : new DOMRect(s.x - 40, s.y - 20, 80, 40);
  };
  function closeUp(s: Step): Cam {
    const v = p!.meta().viewport, r = target(s);
    const z = Math.max(1.08, Math.min(screen.clientWidth < 600 ? 2.3 : 1.9, (v.w * (r.width > v.w / 2 ? 0.92 : 0.42)) / r.width, (v.h * 0.5) / r.height));
    return { z, x: r.left + r.width / 2, y: r.top + r.height / 2 };
  }

  // ---- a step ----
  function lit(on: boolean) { waiting = on; spent = 0; screen.classList.toggle("waiting", on); }
  function fill(k: number, f: number) { bars.forEach((b, j) => b.style.setProperty("--fill", String(j < k ? 1 : j === k ? f : 0))); }

  function arrive() {
    const s = steps[i], u = unit(), r = target(s), pad = 8;
    look(closeUp(s));
    Object.assign(hole.style, { left: `${r.left * u - pad}px`, top: `${r.top * u - pad}px`, width: `${r.width * u + pad * 2}px`, height: `${r.height * u + pad * 2}px` });
    // On a small target the hotspot sits on the corner, so it doesn't cover the words.
    const small = r.width < 420, sx = small ? r.right * u + pad : s.x * u, sy = small ? r.bottom * u + pad : s.y * u;
    Object.assign(spot.style, { left: `${sx}px`, top: `${sy}px` });
    textEl.textContent = s.label;
    nEl.textContent = String(i + 1);
    // The tooltip isn't scaled: it goes beside the lit box, where the camera will have put it.
    const c = shift(view), W = screen.clientWidth, H = screen.clientHeight, tw = tip.offsetWidth, th = tip.offsetHeight;
    const L = c.tx + r.left * c.s, R = c.tx + r.right * c.s, T = c.ty + r.top * c.s, B = c.ty + r.bottom * c.s;
    const side = L - tw - 34 > 10 ? "left" : R + tw + 34 < W - 10 ? "right" : B + th + 34 < H ? "below" : "above";
    const x = side === "left" ? L - tw - 30 : side === "right" ? R + 30 : Math.max(10, Math.min(W - tw - 10, (small ? (L + R) / 2 : c.tx + s.x * c.s) - tw / 2));
    const y = side === "below" ? B + 28 : side === "above" ? T - th - 28 : Math.max(10, Math.min(H - th - 10, (T + B) / 2 - th / 2));
    Object.assign(tip.style, { left: `${x}px`, top: `${y}px` });
    tip.dataset.side = side;
    lit(true);
  }

  async function goTo(k: number, play: boolean) {
    if (!p) return;
    const my = ++token;
    lit(false);
    i = k;
    back.disabled = k === 0;
    fill(k, 0);
    if (k >= steps.length) {
      const end = p.playUntil(p.meta().durationMs);
      await end; if (my !== token) return;
      look(wide());
      await wait(2600);
      if (my !== token) return;
      if (running) void open(); else next.focus({ preventScroll: true });
      return;
    }
    if (play) {
      const s = steps[k];
      look({ z: 1.3, x: s.x, y: s.y });
      await p.playUntil(s.at);
    } else { p.pause(); await p.seek(steps[k].at); }
    if (my === token) arrive();
  }
  // From the top: the whole page first, then in to the first step.
  async function open() {
    if (!p) return; // tapped before the player has loaded
    const my = ++token;
    lit(false); i = 0; fill(0, 0); back.disabled = true;
    p.pause();
    await p.seek(0);
    if (my !== token) return;
    look(wide());
    await wait(reduce ? 0 : MOVE);
    if (my === token) await goTo(0, !reduce);
  }
  const forward = () => (i >= steps.length ? void open() : void goTo(i + 1, true));

  // ---- moving on by itself ----
  function setRunning(on: boolean) {
    running = on;
    auto.setAttribute("aria-pressed", String(on));
    auto.setAttribute("aria-label", on ? "Pause the demo" : "Play the demo");
  }
  function clock(t: number) {
    const dt = last ? Math.min(100, t - last) : 0;
    last = t;
    if (waiting && running && visible && !hover) {
      spent += dt;
      fill(i, Math.min(1, spent / STAY));
      if (spent >= STAY) forward();
    }
    if (visible) requestAnimationFrame(clock); else last = 0;
  }
  screen.addEventListener("pointerenter", (e) => { if (e.pointerType === "mouse") hover = true; });
  screen.addEventListener("pointerleave", () => { hover = false; });
  const drive = (fn: () => void) => () => { closePane(); setRunning(false); fn(); };
  spot.addEventListener("click", drive(forward));
  next.addEventListener("click", drive(forward));
  back.addEventListener("click", drive(() => void goTo(Math.max(0, i - 1), false)));
  bars.forEach((b, k) => b.addEventListener("click", drive(() => void goTo(k, false))));
  auto.addEventListener("click", () => { if (!pane.hidden) { closePane(); setRunning(true); void open(); return; } setRunning(!running); if (running && i >= steps.length) void open(); });

  // ---- files ----
  async function load(f: string) {
    if (f === file) return;
    file = f;
    el.removeAttribute("src");
    const ready = new Promise((r) => el.addEventListener("load", r, { once: true }));
    el.setAttribute("src", `${base}rec/${f}`);
    await ready;
    p = el.player!;
    p.onFrame((_m, ctx) => { byId = ctx.byId; });
    const m = p.meta();
    steps = m.markers.map((mk, k) => {
      const until = m.markers[k + 1]?.ms ?? Infinity;
      const c = m.clicks.find((c) => c.ms > mk.ms && c.ms < until) || m.clicks.find((c) => c.ms > mk.ms);
      return { label: mk.label || mk.name, at: c ? c.ms - 120 : mk.ms, x: c?.x ?? m.viewport.w / 2, y: c?.y ?? m.viewport.h / 2, nodeId: c?.nodeId };
    });
  }
  function link(f: string) {
    links[0].href = `${base}rec/${f}`; links[0].textContent = `↓ ${f}`;
    links[1].href = `${base}rec/${f.replace(/dcast$/, "inspect.txt")}`;
  }
  function closePane() {
    if (pane.hidden) return;
    link(file);
    pane.hidden = true;
    nameEl.textContent = title;
    tabs.forEach((o) => o.setAttribute("aria-selected", String(o.dataset.demoTab === (file.includes("patched") ? "patched" : "try"))));
  }
  const title = nameEl.textContent!, links = [...root.querySelectorAll<HTMLAnchorElement>(".file-row a")];
  for (const t of tabs) t.addEventListener("click", async () => {
    tabs.forEach((o) => o.setAttribute("aria-selected", String(o === t)));
    const mode = t.dataset.demoTab;
    pane.hidden = mode !== "agent";
    nameEl.textContent = mode === "agent" ? "Terminal" : title;
    token++; lit(false); p?.pause();
    if (mode === "agent") { link("pricing-tour.dcast"); return; }
    const f = mode === "patched" ? "pricing-tour.patched.dcast" : "pricing-tour.dcast";
    link(f);
    await load(f);
    if (file === f && pane.hidden) { setRunning(!reduce); void open(); }
  });

  new ResizeObserver(() => { if (!p) return; screen.classList.add("still"); if (waiting) { const s = spent; arrive(); spent = s; } else look(view); requestAnimationFrame(() => screen.classList.remove("still")); }).observe(screen);
  let begun = false;
  new IntersectionObserver(async (e) => {
    const was = visible;
    visible = e[0].isIntersecting;
    if (!visible) return;
    if (!was) requestAnimationFrame(clock);
    if (begun) return;
    begun = true;
    await load("pricing-tour.dcast");
    await open();
  }, { threshold: 0.35 }).observe(screen);
}
