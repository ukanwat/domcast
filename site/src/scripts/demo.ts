// The product-demos section: a click-through guided demo, driven by <domcast-player>, like an
// interactive demo embed. Everything comes from the recording (rec/pricing-tour.dcast, made by
// recordings/demo.cjs):
//   - steps are the file's marks (`domcast mark --label "…"`), and their labels are the tooltips;
//   - each step's hotspot is the first recorded click after its mark, at the recorded position,
//     with the clicked element outlined (its box measured in the replay);
//   - Next plays the real recording up to the next step's click and waits there.
// Tabs: "Patched later" swaps in pricing-tour.patched.dcast at the same step; "Made by an agent" shows how
// it was recorded.
import { rectOf } from "./ops";

type Player = {
  seek(ms: number): Promise<void>;
  play(): void;
  pause(): void;
  playUntil(ms: number): Promise<void>;
  meta(): { durationMs: number; viewport: { w: number; h: number }; clicks: { ms: number; x: number; y: number; nodeId?: number }[]; markers: { ms: number; name: string; label?: string }[] };
  onFrame(fn: (ms: number, ctx: { byId: (id: number) => Node | null }) => void): () => void;
};
type PlayerEl = HTMLElement & { player: Player | null };
type Step = { label: string; at: number; x: number; y: number; nodeId?: number };

export function mountDemo(screen: HTMLElement, base: string) {
  const section = screen.closest("section")!;
  const el = screen.querySelector<PlayerEl>("domcast-player")!;
  const spot = screen.querySelector<HTMLButtonElement>(".demo-spot")!;
  const tip = screen.querySelector<HTMLElement>(".demo-tip")!;
  const nEl = screen.querySelector<HTMLElement>("[data-demo-n]")!;
  const textEl = screen.querySelector<HTMLElement>("[data-demo-text]")!;
  const back = screen.querySelector<HTMLButtonElement>("[data-demo-back]")!;
  const next = screen.querySelector<HTMLButtonElement>("[data-demo-next]")!;
  const bars = [...screen.querySelectorAll<HTMLElement>(".demo-progress i")];
  const agentPane = screen.querySelector<HTMLElement>('[data-pane="agent"]')!;
  const cap = section.querySelector<HTMLElement>("[data-demo-cap]")!;
  const urlEl = section.querySelector<HTMLElement>("[data-card-url]")!;
  const tabs = [...section.querySelectorAll<HTMLButtonElement>("[data-demo-tab]")];
  const hole = document.createElement("div");
  hole.className = "demo-hole";
  hole.hidden = true;
  screen.append(hole);

  let p: Player | null = null, steps: Step[] = [], i = 0, busy = false, byId: ((id: number) => Node | null) | null = null;
  let file = "pricing-tour.dcast";

  const load = (f: string) => new Promise<Player>((res) => {
    const src = `${base}rec/${f}`;
    if (el.getAttribute("src") === src && el.player) return res(el.player);
    el.addEventListener("load", () => res(el.player!), { once: true });
    el.setAttribute("src", src);
  });

  async function ready(f: string) {
    file = f;
    p = await load(f);
    p.onFrame((_m, ctx) => { byId = ctx.byId; });
    const m = p.meta();
    steps = m.markers.map((mk, k) => {
      const until = m.markers[k + 1]?.ms ?? Infinity;
      const c = m.clicks.find((c) => c.ms > mk.ms && c.ms < until) || m.clicks.find((c) => c.ms > mk.ms);
      return { label: mk.label || mk.name, at: c ? c.ms - 120 : mk.ms, x: c?.x ?? m.viewport.w / 2, y: c?.y ?? m.viewport.h / 2, nodeId: c?.nodeId };
    });
  }

  // Wait on step k: the replay paused just before the click, with the hotspot and tooltip on it.
  async function show(k: number, seek = true) {
    if (!p) return;
    i = Math.max(0, Math.min(steps.length, k));
    if (seek) await p.seek(i < steps.length ? steps[i].at : p.meta().durationMs);
    p.pause();
    bars.forEach((b, j) => b.classList.toggle("on", j <= i));
    back.disabled = i === 0;
    if (i >= steps.length) {
      nEl.textContent = `${steps.length}`;
      textEl.textContent = "That's the whole flow. Every step above is part of one .dcast file.";
      next.textContent = "Start over";
      hole.hidden = true;
      place(spot, -999, -999);
      placeTip(screen.clientWidth / 2, screen.clientHeight / 2);
      screen.classList.add("waiting");
      return;
    }
    const s = steps[i];
    nEl.textContent = `${i + 1}`;
    textEl.textContent = s.label;
    next.textContent = i === steps.length - 1 ? "Finish" : "Next";
    const k2 = screen.clientWidth / p.meta().viewport.w;
    const x = s.x * k2, y = s.y * k2;
    place(spot, x, y);
    const r = s.nodeId && byId ? rectOf(byId(s.nodeId)) : null;
    if (r && r.width > 4 && r.height > 4 && r.width < p.meta().viewport.w * 0.9) {
      Object.assign(hole.style, { left: `${r.left * k2 - 6}px`, top: `${r.top * k2 - 6}px`, width: `${r.width * k2 + 12}px`, height: `${r.height * k2 + 12}px` });
      hole.hidden = false;
    } else hole.hidden = true;
    placeTip(x, y);
    screen.classList.add("waiting");
  }
  function place(n: HTMLElement, x: number, y: number) { n.style.left = `${x}px`; n.style.top = `${y}px`; }
  function placeTip(x: number, y: number) {
    const W = screen.clientWidth, H = screen.clientHeight, tw = tip.offsetWidth || 270, th = tip.offsetHeight || 120;
    let left = x + 26 + tw < W - 10 ? x + 26 : x - 26 - tw;
    left = Math.max(10, Math.min(W - tw - 10, left));
    let top = y + 22 + th < H - 30 ? y + 22 : y - 22 - th;
    top = Math.max(10, top);
    Object.assign(tip.style, { left: `${left}px`, top: `${top}px` });
  }

  // Next: play the real recording to the next step's moment, then wait there.
  async function go() {
    if (!p || busy) return;
    if (i >= steps.length) { await show(0); return; }
    busy = true;
    screen.classList.remove("waiting");
    hole.hidden = true;
    const target = i + 1 < steps.length ? steps[i + 1].at : p.meta().durationMs;
    await p.playUntil(target);
    busy = false;
    await show(i + 1, false);
  }
  next.addEventListener("click", go);
  spot.addEventListener("click", go);
  back.addEventListener("click", () => { if (!busy) show(i - 1); });

  for (const t of tabs) {
    t.addEventListener("click", async () => {
      tabs.forEach((o) => o.setAttribute("aria-selected", String(o === t)));
      if (t.dataset.cap) cap.innerHTML = t.dataset.cap;
      const mode = t.dataset.demoTab;
      agentPane.hidden = mode !== "agent";
      if (mode === "agent") { screen.classList.remove("waiting"); hole.hidden = true; p?.pause(); urlEl.textContent = "how pricing-tour.dcast was made"; return; }
      const f = mode === "patched" ? "pricing-tour.patched.dcast" : "pricing-tour.dcast";
      urlEl.textContent = mode === "patched" ? "slackwater.example/pricing · patched" : "slackwater.example/pricing · guided demo";
      const keep = i;
      if (f !== file) await ready(f);
      await show(mode === "patched" ? 0 : keep);
    });
  }

  new ResizeObserver(() => { if (screen.classList.contains("waiting")) show(i, false); }).observe(screen);
  new IntersectionObserver(async (e, o) => {
    if (!e[0].isIntersecting) return;
    o.disconnect();
    await ready(file);
    await show(0);
  }, { rootMargin: "300px" }).observe(screen);
}
