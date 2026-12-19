// Landing page behaviour. Every replay is a <domcast-player> playing a real
// file under rec/ (made by recordings/make.sh); the studio add-on draws the pointer.
// - the hero: show.ts plays the chapters in the laptop frame, one after another;
// - each section card: its tab bar switches what the window shows (a moment of a recording,
//   another file, a live search, a diff drawn on the page, or a text pane), and the caption
//   under the card follows the tab.
import { mountShow } from "./show";
import { rectOf } from "./ops";
import { mountDemo } from "./demo";
import { mountDuo } from "./live";

type Player = {
  seek(ms: number): Promise<void>;
  play(): void;
  pause(): void;
  search(q: string): { ms: number; nodeId: number; snippet: string }[];
  meta(): { durationMs: number; viewport: { w: number; h: number } };
  onFrame(fn: (ms: number, ctx: { byId: (id: number) => Node | null }) => void): () => void;
  on(ev: "time", fn: (e: { ms: number }) => void): () => void;
};
type PlayerEl = HTMLElement & { player: Player | null };

const base = document.body.dataset.base || "/";
const url = (f: string) => base + f;
const $$ = <T extends Element = HTMLElement>(sel: string, root: ParentNode = document) => [...root.querySelectorAll<T>(sel)];
const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;

// Copy buttons.
for (const box of $$("[data-copy]")) {
  const btn = box.querySelector("button")!;
  let t = 0;
  btn.addEventListener("click", async () => {
    try { await navigator.clipboard.writeText(box.dataset.copy || ""); } catch { getSelection()?.selectAllChildren(box.querySelector("code")!); }
    box.classList.add("done");
    clearTimeout(t);
    t = window.setTimeout(() => box.classList.remove("done"), 1400);
  });
}

// Nav gets a hairline once the page scrolls.
const nav = document.querySelector(".nav")!;
addEventListener("scroll", () => nav.classList.toggle("scrolled", scrollY > 8), { passive: true });

mountShow(document.getElementById("show")!);
mountDemo(document.getElementById("demo")!, base);
mountDuo(document.querySelector<HTMLElement>("[data-duo]")!);

// ---- section cards ----
function loaded(el: PlayerEl, src: string): Promise<Player> {
  return new Promise((res) => {
    if (el.getAttribute("src") === src && el.player) return res(el.player);
    el.addEventListener("load", () => res(el.player!), { once: true });
    el.setAttribute("src", src);
  });
}

for (const card of $$("[data-card]")) {
  const section = card.closest("section")!;
  const el = card.querySelector<PlayerEl>("domcast-player");
  const screen = card.querySelector<HTMLElement>(".screen")!;
  const panes = $$<HTMLElement>("[data-pane]", screen);
  const tabs = $$<HTMLButtonElement>("[role=tab]", card);
  const cap = section.querySelector<HTMLElement>("[data-card-cap]");
  const urlEl = card.querySelector<HTMLElement>("[data-card-url]");
  const defaultFile = el?.dataset.src;
  let visible = false, started = false, token = 0, follow: (() => void) | null = null;

  const overlays = () => screen.querySelectorAll(".hitbox, .dbox").forEach((o) => o.remove());

  async function activate(tab: HTMLButtonElement, play: boolean) {
    const my = ++token;
    tabs.forEach((t) => t.setAttribute("aria-selected", String(t === tab)));
    if (tab.dataset.url && urlEl) urlEl.textContent = tab.dataset.url;
    if (cap && tab.dataset.cap) cap.innerHTML = tab.dataset.cap;
    overlays();
    if (tab.dataset.pane) {
      el?.player?.pause();
      if (el) el.hidden = true;
      panes.forEach((p) => (p.hidden = p.dataset.pane !== tab.dataset.pane));
      return;
    }
    panes.forEach((p) => (p.hidden = true));
    if (!el) return;
    el.hidden = false;
    const file = tab.dataset.file || defaultFile!.replace(/^rec\//, "");
    const p = await loaded(el, url(`rec/${file}`));
    if (my !== token) return;
    p.pause();
    let byId: ((id: number) => Node | null) | null = null;
    const off = p.onFrame((_m, ctx) => { byId = ctx.byId; });
    if (tab.dataset.search) {
      const q = tab.dataset.search;
      const hits = p.search(q);
      const seen = new Set<number>();
      const moments = hits.filter((h) => { const k = Math.round(h.ms / 300); if (seen.has(k)) return false; seen.add(k); return true; });
      // Jump to the first moment whose match is actually on screen, and outline it.
      for (const h of moments) {
        await p.seek(h.ms + 40);
        if (box(byId, h.nodeId, p, "hitbox")) break;
      }
      if (cap) cap.innerHTML = `<b>${hits.length} matches for “${q}”.</b> On screen at ${moments.slice(0, 4).map((m) => (m.ms / 1000).toFixed(1) + " s").join(", ")}: every moment the words appeared, with the element that showed them.`;
    } else {
      const at = tab.dataset.at === "end" ? p.meta().durationMs : Number(tab.dataset.at || 0);
      await p.seek(at);
      if (tab.dataset.diff) {
        const d = await fetch(url(tab.dataset.diff)).then((r) => r.json());
        if (my !== token) { off(); return; }
        for (const c of d.changes) if (c.op !== "removed" && c.b_id) box(byId, c.b_id, p, `dbox ${c.op}`, { added: "added", text: "reworded" }[c.op as "added" | "text"]);
      }
      if (play && !reduce) p.play();
    }
    off();
  }

  function box(byId: ((id: number) => Node | null) | null, id: number, p: Player, cls: string, tag?: string) {
    const n = byId?.(id);
    const r = rectOf(n || null);
    const vp = p.meta().viewport;
    if (!r || r.width < 2 || r.height < 2 || r.bottom < 0 || r.top > vp.h || r.right < 0 || r.left > vp.w) return false;
    const s = screen.clientWidth / vp.w;
    const o = document.createElement("div");
    o.className = cls;
    if (tag) o.dataset.tag = tag;
    Object.assign(o.style, { left: `${r.left * s - 3}px`, top: `${r.top * s - 3}px`, width: `${r.width * s + 6}px`, height: `${r.height * s + 6}px` });
    screen.append(o);
    return true;
  }

  // A card whose tabs are moments of one recording (the agent's marks) plays through, and the
  // tab follows the playhead; clicking a tab jumps there and plays on.
  // Step tabs are moments of the one recording; other tabs (a pane, an "ask" moment) pause the
  // follow until a step is clicked again.
  const steps = tabs.filter((t) => t.dataset.at !== undefined && !t.dataset.file && !t.dataset.pane && t.dataset.ask === undefined);
  const stepsOnly = steps.length >= 2 && !tabs.some((t) => t.dataset.file);
  let manual = false;
  tabs.forEach((t) => t.addEventListener("click", () => {
    manual = !steps.includes(t);
    activate(t, stepsOnly && !manual);
  }));

  new IntersectionObserver((e) => {
    visible = e[0].isIntersecting;
    if (!visible) { el?.player?.pause(); return; }
    if (started) return;
    started = true;
    if (stepsOnly && el) {
      loaded(el, url(defaultFile!)).then((p) => {
        follow = p.on("time", (ev) => {
          if (manual) return;
          let cur = steps[0];
          for (const t of steps) if (Number(t.dataset.at) <= ev.ms + 60) cur = t;
          if (cur.getAttribute("aria-selected") !== "true") {
            tabs.forEach((t) => t.setAttribute("aria-selected", String(t === cur)));
            if (cap && cur.dataset.cap) cap.innerHTML = cur.dataset.cap;
          }
          if (ev.ms >= p.meta().durationMs - 40 && !reduce) setTimeout(() => { p.seek(0).then(() => visible && p.play()); }, 1600);
        });
        p.seek(0).then(() => { if (!reduce) p.play(); });
      });
    } else activate(tabs[0], false);
  }, { threshold: 0.45 }).observe(card);
  void follow;
}

// The frozen page: the exported HTML, laid out at the recording's 1280 px and scaled to the window.
for (const f of $$<HTMLIFrameElement>("iframe.frozen")) {
  const fit = () => { const s = f.parentElement!.clientWidth / 1280; f.style.transform = `scale(${s})`; };
  new IntersectionObserver((e, o) => { if (!e[0].isIntersecting) return; o.disconnect(); f.src = f.dataset.src!; fit(); }, { rootMargin: "400px" }).observe(f);
  new ResizeObserver(fit).observe(f.parentElement!);
}

// "Plays wherever you host it": each embedded player loads when it comes near the viewport and
// plays on a loop, so every context shows a real recording running.
for (const el of $$<PlayerEl>("domcast-player[data-host-src]")) {
  new IntersectionObserver((e, o) => {
    if (!e[0].isIntersecting) return;
    o.disconnect();
    el.addEventListener("load", () => {
      const p = el.player!;
      p.seek(0).then(() => { if (!reduce) p.play(); });
      p.on("time", (ev) => { if (ev.ms >= p.meta().durationMs - 40 && !reduce) setTimeout(() => p.seek(0).then(() => p.play()), 900); });
    }, { once: true });
    el.setAttribute("src", url(el.dataset.hostSrc!));
  }, { rootMargin: "500px" }).observe(el);
}
