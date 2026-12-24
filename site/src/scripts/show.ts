// The hero player: one framed <domcast-player studio> that plays the chapters in order.
// Each chapter is a real recording. It can end on a "turn": the same moment from the patched /
// redacted / newer file. Then the next chapter starts, so a visitor who only watches sees all of them. Clicking a tab jumps there.

type Player = {
  seek(ms: number): Promise<void>;
  play(): void;
  pause(): void;
  meta(): { durationMs: number; viewport: { w: number; h: number } };
  on(ev: "time" | "state", fn: (e: any) => void): () => void;
  onFrame(fn: (ms: number, ctx: { byId: (id: number) => Node | null }) => void): () => void;
};
type PlayerEl = HTMLElement & { player: Player | null };
type Chapter = {
  id: string; tab: string; file: string;
  turn?: { file: string; at: "start" | "end"; diff?: string };
};

export function mountShow(root: HTMLElement) {
  const base = root.dataset.base || "/";
  const chapters: Chapter[] = JSON.parse(root.dataset.chapters!);
  const el = root.querySelector<PlayerEl>("domcast-player")!;
  const screen = root.querySelector<HTMLElement>(".screen")!;
  const tabs = [...root.querySelectorAll<HTMLButtonElement>("[data-ch]")];
  const $ = (k: string) => root.querySelector<HTMLElement>(`[data-${k}]`)!;
  const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;

  let idx = 0, phase: "play" | "turn" = "play", dur = 1, holdTimer = 0, holdStart = 0;
  let visible = false, unsubs: (() => void)[] = [];
  const HOLD_TURN = 3800, HOLD_END = 1400;

  // Play only while the player is on screen.
  new IntersectionObserver((e) => {
    visible = e[0].isIntersecting;
    const p = el.player;
    if (!p) return;
    if (visible && phase === "play" && !reduce) p.play();
    else p.pause();
  }, { threshold: 0.35 }).observe(screen);

  function setTab(i: number, fill: number) {
    tabs.forEach((t, j) => {
      t.setAttribute("aria-selected", String(j === i));
      t.style.setProperty("--fill", String(j < i ? 1 : j === i ? fill : 0));
    });
  }

  function load(i: number, file: string): Promise<Player> {
    for (const u of unsubs) u();
    unsubs = [];
    return new Promise((res) => {
      el.addEventListener("load", () => res(el.player!), { once: true });
      el.setAttribute("src", `${base}rec/${file}`);
    });
  }

  async function chapter(i: number) {
    clearTimeout(holdTimer);
    idx = (i + chapters.length) % chapters.length;
    phase = "play";
    const c = chapters[idx];
    clearDiff();
    $("file-name").textContent = c.file;
    $("file").setAttribute("href", `${base}rec/${c.file}`);
    setTab(idx, 0);
    const p = await load(idx, c.file);
    if (chapters[idx] !== c) return;
    dur = p.meta().durationMs;
    unsubs.push(p.on("time", (e) => tick(e.ms)));
    await p.seek(0);
    tick(0);
    if (visible && !reduce) p.play();
  }

  function tick(ms: number) {
    if (phase !== "play") return;
    const f = Math.min(1, ms / dur);
    setTab(idx, f * (chapters[idx].turn ? 0.8 : 0.92));
    if (ms >= dur - 40) end();
  }

  async function end() {
    if (phase !== "play") return;
    phase = "turn";
    const c = chapters[idx];
    const at = el.player;
    at?.pause();
    if (c.turn) {
      const t = c.turn;
      const p = await load(idx, t.file);
      if (chapters[idx] !== c) return;
      await p.seek(t.at === "end" ? p.meta().durationMs : 0);
      if (t.diff) await drawDiff(p, t.diff);
      $("file-name").textContent = t.file;
      $("file").setAttribute("href", `${base}rec/${t.file}`);
    }
    hold(c.turn ? HOLD_TURN : HOLD_END, c.turn ? 0.8 : 0.92);
  }

  function hold(ms: number, from: number) {
    holdStart = performance.now();
    const anim = () => {
      if (phase !== "turn") return;
      const k = Math.min(1, (performance.now() - holdStart) / ms);
      setTab(idx, from + (1 - from) * k);
      if (k < 1) requestAnimationFrame(anim);
    };
    requestAnimationFrame(anim);
    holdTimer = window.setTimeout(() => { if (visible && !reduce) chapter(idx + 1); else waitVisible(); }, ms);
  }
  function waitVisible() {
    const t = window.setInterval(() => { if (visible) { clearInterval(t); chapter(idx + 1); } }, 400);
  }

  // Diff marks drawn on the newer file, from `domcast diff --json` (written by make.sh).
  let diffBoxes: HTMLElement[] = [];
  function clearDiff() { for (const b of diffBoxes) b.remove(); diffBoxes = []; }
  async function drawDiff(p: Player, file: string) {
    const d: { changes: { op: string; b_id?: number }[] } = await fetch(`${base}rec/${file}`).then((r) => r.json());
    let byId: ((id: number) => Node | null) | null = null;
    const off = p.onFrame((_m, ctx) => { byId = ctx.byId; });
    await p.seek(0);
    off();
    const vw = p.meta().viewport.w, s = screen.clientWidth / vw;
    const tag = { added: "added", text: "reworded" } as Record<string, string>;
    for (const c of d.changes) {
      if (c.op === "removed" || !c.b_id || !byId) continue;
      const n = (byId as (id: number) => Node | null)(c.b_id);
      const r = rectOf(n);
      if (!r || r.width < 2 || r.height < 2) continue;
      const b = document.createElement("div");
      b.className = `dbox ${c.op}`;
      b.dataset.tag = tag[c.op] || c.op;
      Object.assign(b.style, { left: `${r.left * s}px`, top: `${r.top * s}px`, width: `${r.width * s}px`, height: `${r.height * s}px` });
      screen.append(b);
      diffBoxes.push(b);
    }
  }
  function rectOf(n: Node | null): DOMRect | null {
    if (!n) return null;
    if (n.nodeType === 3) { const r = n.ownerDocument!.createRange(); r.selectNodeContents(n); return r.getBoundingClientRect(); }
    if (n.nodeType !== 1) return null;
    const r = (n as Element).getBoundingClientRect();
    if (r.width && r.height) return r;
    const k = [...(n as Element).children].map((c) => c.getBoundingClientRect()).filter((c) => c.width && c.height);
    if (!k.length) return null;
    const l = Math.min(...k.map((c) => c.left)), t = Math.min(...k.map((c) => c.top));
    return new DOMRect(l, t, Math.max(...k.map((c) => c.right)) - l, Math.max(...k.map((c) => c.bottom)) - t);
  }

  tabs.forEach((t, i) => t.addEventListener("click", () => chapter(i)));
  // Arrow keys move between chapters when a tab has focus.
  root.querySelector("[role=tablist]")!.addEventListener("keydown", (e) => {
    const k = (e as KeyboardEvent).key;
    if (k !== "ArrowRight" && k !== "ArrowLeft") return;
    e.preventDefault();
    const i = (idx + (k === "ArrowRight" ? 1 : -1) + chapters.length) % chapters.length;
    chapter(i).then(() => tabs[i].focus());
  });
  customElements.whenDefined("domcast-player").then(() => chapter(0));
}
