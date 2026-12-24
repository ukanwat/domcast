// "What it's for": six jobs, each shown on a real recording. The list moves on by itself until
// someone picks one. A stage loads its recordings the first time it is shown.
type Player = {
  seek(ms: number): Promise<void>; play(): void; pause(): void;
  meta(): { durationMs: number };
  on(ev: "time", fn: (e: { ms: number }) => void): () => void;
};
type PlayerEl = HTMLElement & { player: Player | null };

export function mountJobs(root: HTMLElement, base: string) {
  const tabs = [...root.querySelectorAll<HTMLButtonElement>("[role=tab]")];
  const stages = [...root.querySelectorAll<HTMLElement>("[data-job]")];
  const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const STAY = 8000;
  let cur = -1, visible = false, held = false, left = STAY, last = 0;

  const load = (el: PlayerEl) => new Promise<Player>((res) => {
    if (el.player) return res(el.player);
    el.addEventListener("load", () => res(el.player!), { once: true });
    if (!el.hasAttribute("src")) el.setAttribute("src", base + el.dataset.src!);
  });

  async function start(stage: HTMLElement, i: number) {
    const els = [...stage.querySelectorAll<PlayerEl>("domcast-player")];
    const ps = await Promise.all(els.map(load));
    const wipe = stage.querySelector<HTMLElement>("[data-wipe]");
    if (!stage.dataset.ready) {
      stage.dataset.ready = "1";
      if (wipe) mountWipe(wipe);
      else {
        const from = Number(els[0].dataset.from || 0), to = Number(els[0].dataset.to || ps[0].meta().durationMs - 40);
        const rows = [...stage.querySelectorAll<HTMLElement>("[data-ms]")];
        let wait = false;
        await ps[0].seek(from);
        ps[0].on("time", ({ ms }) => {
          let on: HTMLElement | null = null;
          for (const r of rows) { r.classList.remove("on"); if (Number(r.dataset.ms) <= ms + 30) on = r; }
          on?.classList.add("on");
          if (ms >= to && !wait) { wait = true; ps[0].pause(); setTimeout(() => ps[0].seek(from).then(() => { wait = false; if (cur === i && visible && !reduce) ps[0].play(); }), 1300); }
        });
        for (const r of rows) r.addEventListener("click", () => { held = true; void ps[0].seek(Number(r.dataset.ms)); });
      }
    }
    if (wipe) await Promise.all(ps.map((p, k) => p.seek(els[k].dataset.at === "end" ? p.meta().durationMs : Number(els[k].dataset.at || 0))));
    else if (cur === i && visible && !reduce) ps[0].play();
  }

  // Two files at the same moment, with a divider between them.
  function mountWipe(w: HTMLElement) {
    const r = w.querySelector<HTMLInputElement>("input")!;
    const set = () => w.style.setProperty("--x", `${r.value}%`);
    r.addEventListener("input", () => { held = true; w.classList.add("held"); set(); });
    set();
    if (reduce) return;
    const t0 = performance.now(), sign = w.classList.contains("from-right") ? -1 : 1;
    const go = (t: number) => {
      if (w.classList.contains("held")) return;
      if (visible && !w.closest<HTMLElement>("[data-job]")!.hidden) { r.value = String(50 - sign * 42 * Math.cos((t - t0) / 1500)); set(); }
      requestAnimationFrame(go);
    };
    requestAnimationFrame(go);
  }

  function pick(i: number) {
    if (i === cur) return;
    stages[cur]?.querySelectorAll<PlayerEl>("domcast-player").forEach((e) => e.player?.pause());
    cur = i; left = STAY;
    tabs.forEach((t, j) => { t.setAttribute("aria-selected", String(j === i)); t.tabIndex = j === i ? 0 : -1; t.style.setProperty("--fill", "0"); });
    stages.forEach((s, j) => (s.hidden = j !== i));
    void start(stages[i], i);
  }
  tabs.forEach((t, i) => t.addEventListener("click", () => { held = true; pick(i); }));
  root.querySelector("[role=tablist]")!.addEventListener("keydown", (e) => {
    const d = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[(e as KeyboardEvent).key];
    if (!d) return;
    e.preventDefault(); held = true;
    const i = (cur + d + tabs.length) % tabs.length;
    pick(i); tabs[i].focus();
  });

  const clock = (t: number) => {
    if (!visible || held || reduce) { last = 0; tabs[cur]?.style.setProperty("--fill", "0"); return; }
    if (last) left -= t - last;
    last = t;
    tabs[cur].style.setProperty("--fill", String(1 - left / STAY));
    if (left <= 0) pick((cur + 1) % tabs.length);
    requestAnimationFrame(clock);
  };
  new IntersectionObserver((e) => {
    const was = visible;
    visible = e[0].isIntersecting;
    if (visible && !was) { if (cur < 0) pick(0); else void start(stages[cur], cur); last = 0; requestAnimationFrame(clock); }
    if (!visible && cur >= 0) stages[cur].querySelectorAll<PlayerEl>("domcast-player").forEach((p) => p.player?.pause());
  }, { threshold: 0.3 }).observe(root);
}
