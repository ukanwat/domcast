// A big replay with a timeline: <figure class="rp"> holding a <domcast-player>, a play button,
// a ruler with numbered steps and a row of step buttons. Steps are the file's own markers
// (`domcast mark`), or its recorded clicks with data-steps="clicks". Optional:
//   data-variants='[{"label","file"}, …]'  switch files at the same moment (e.g. recorded / patched)
//   data-diff="x.diff.json"                outline what `domcast diff` found, on the page itself
// Plays once when it scrolls into view.
import { loaded, type PlayerEl } from "./bench";

type Mark = { ms: number; label: string; kind?: string };
const fmt = (ms: number) => {
  const s = Math.max(0, ms) / 1000;
  return `${Math.floor(s / 60)}:${(s % 60).toFixed(1).padStart(4, "0")}`;
};
const esc = (s: string) => s.replace(/[&<>"]/g, (c) => `&${{ "&": "amp", "<": "lt", ">": "gt", '"': "quot" }[c]};`);

export function mountReplay(fig: HTMLElement, url: (p: string) => string) {
  const el = fig.querySelector<PlayerEl>("domcast-player")!;
  const stage = fig.querySelector<HTMLElement>(".rp-stage")!;
  const ruler = fig.querySelector<HTMLElement>(".ruler")!;
  const play = fig.querySelector<HTMLButtonElement>(".play")!;
  const time = fig.querySelector<HTMLElement>(".time")!;
  const steps = fig.querySelector<HTMLElement>(".rp-steps");
  const variants: { label: string; file: string }[] = JSON.parse(fig.dataset.variants || "[]");
  let dur = 1, ms = 0, playing = false, first = true, marks: Mark[] = [];
  let marksFile: Promise<void> | null = null;
  let diff: { changes: { op: string; a_id?: number; b_id?: number }[] } | null = null;
  const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;

  new IntersectionObserver((e, o) => {
    if (!e[0].isIntersecting) return;
    o.disconnect();
    el.setAttribute("src", url(el.dataset.src!));
    if (fig.dataset.diff) fetch(url(fig.dataset.diff)).then((r) => r.json()).then((d) => { diff = d; outline(); });
  }, { rootMargin: "300px" }).observe(fig);

  // Variant tabs: same moment, other file.
  for (const b of fig.querySelectorAll<HTMLButtonElement>("[data-variant]")) {
    b.addEventListener("click", () => {
      for (const o of fig.querySelectorAll("[data-variant]")) o.setAttribute("aria-selected", String(o === b));
      const at = ms;
      el.addEventListener("load", () => el.player!.seek(at), { once: true });
      el.dataset.src = `rec/${b.dataset.variant}`;
      el.setAttribute("src", url(el.dataset.src));
    });
  }

  // The replay's own nodes, by recorded id (from the frame hook), measured in replay pixels.
  // Text nodes are measured with a Range; elements with no box (display: contents) by the
  // union of their children.
  let byId: ((id: number) => Node | null) | null = null;
  function box(id: number): DOMRect | null {
    const n = byId?.(id);
    if (!n) return null;
    if (n.nodeType === 3) { const r = n.ownerDocument!.createRange(); r.selectNodeContents(n); return r.getBoundingClientRect(); }
    if (n.nodeType !== 1) return null;
    const r = (n as Element).getBoundingClientRect();
    if (r.width || r.height) return r;
    const kids = [...(n as Element).children].map((k) => k.getBoundingClientRect()).filter((k) => k.width && k.height);
    if (!kids.length) return null;
    const l = Math.min(...kids.map((k) => k.left)), t = Math.min(...kids.map((k) => k.top));
    return new DOMRect(l, t, Math.max(...kids.map((k) => k.right)) - l, Math.max(...kids.map((k) => k.bottom)) - t);
  }

  // Diff outlines: added/changed text on the newer file, removed on the older one.
  function outline() {
    for (const o of stage.querySelectorAll(".dbox")) o.remove();
    const p = el.player;
    if (!diff || !p) return;
    const older = variants.length && el.dataset.src === `rec/${variants[0].file}`;
    const vw = (p.meta() as any).viewport.w;
    const scale = stage.clientWidth / vw;
    for (const c of diff.changes) {
      const id = older ? c.a_id : c.b_id;
      if (!id || (older && c.op !== "removed") || (!older && c.op === "removed")) continue;
      const r = box(id);
      if (!r || r.width < 2 || r.height < 2 || r.bottom < 0 || r.top > stage.clientHeight / scale) continue;
      const o = document.createElement("div");
      o.className = `dbox ${c.op}`;
      o.dataset.tag = { added: "added", removed: "removed", text: "reworded" }[c.op] || c.op;
      Object.assign(o.style, { left: `${r.left * scale}px`, top: `${r.top * scale}px`, width: `${r.width * scale}px`, height: `${r.height * scale}px` });
      stage.append(o);
    }
  }

  el.addEventListener("load", () => {
    const p = el.player!;
    const meta = p.meta() as any;
    dur = meta.durationMs;
    stage.style.aspectRatio = `${meta.viewport.w} / ${meta.viewport.h}`;
    marks = fig.dataset.steps === "clicks"
      ? meta.clicks.map((c: any) => ({ ms: c.ms, label: c.label || c.selector || "click" }))
      : (meta.markers || []).map((m: any) => ({ ms: m.ms, label: m.label || m.name }));
    build();
    renderSteps(p);
    // data-marks: moments from `domcast inspect --json` (failed requests, console errors,
    // clicks), written next to the file by make.sh.
    if (fig.dataset.marks && !marksFile) {
      marksFile = fetch(url(fig.dataset.marks)).then((r) => r.json()).then((m: Mark[]) => {
        marks = m.sort((a, b) => a.ms - b.ms);
        build();
        renderSteps(p);
        set(ms);
      });
    }
    p.onFrame((_t, ctx) => { byId = ctx.byId; });
    p.on("time", (e) => { set(e.ms); if (diff) outline(); });
    p.on("state", (e) => { playing = e.playing; play.setAttribute("aria-pressed", String(playing)); });
    set(0);
    // Open on the poster frame (data-poster, ms; default the first frame), and play once
    // the figure is mostly on screen, so nobody lands on a half-finished run.
    if (first) {
      first = false;
      const poster = Number(fig.dataset.poster || 0);
      if (poster) p.seek(poster);
      if (!reduce && !fig.dataset.diff) {
        new IntersectionObserver((e, o) => {
          if (!e[0].isIntersecting) return;
          o.disconnect();
          p.seek(0).then(() => p.play());
        }, { threshold: 0.55 }).observe(stage);
      }
    }
    if (fig.dataset.diff) p.seek(0).then(outline);
  });
  loaded(el).then(() => {}); // the load listener above also covers variant switches

  // Steps are numbered 1, 2, 3…; errors are "!".
  const num = (i: number) => (marks[i].kind === "err" ? "!" : String(marks.slice(0, i + 1).filter((m) => m.kind !== "err").length));

  function build() {
    ruler.innerHTML =
      '<div class="ticks"></div><div class="fill"></div>' +
      marks.map((m, i) => `<button type="button" class="mk ${m.kind === "err" ? "err" : "step"}" style="left:${(m.ms / dur) * 100}%" data-ms="${m.ms}" data-label="${esc(m.label)}" aria-label="Go to ${esc(m.label)}">${num(i)}</button>`).join("") +
      '<div class="head"></div>';
    const w = ruler.clientWidth || 800;
    ruler.style.setProperty("--major", `${w / (dur / 1000)}px`);
    ruler.style.setProperty("--minor", `${w / (dur / 1000) / 4}px`);
  }
  new ResizeObserver(() => { build(); set(ms); outline(); }).observe(ruler);

  function renderSteps(p: NonNullable<PlayerEl["player"]>) {
    if (!steps) return;
    steps.replaceChildren(...marks.map((m, i) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = m.kind === "err" ? "err" : "";
      b.innerHTML = `<b>${num(i)}</b>${esc(m.label)}`;
      b.addEventListener("click", () => { p.pause(); p.seek(m.ms + 300); });
      return b;
    }));
  }

  function set(t: number) {
    ms = t;
    ruler.style.setProperty("--x", `${(t / dur) * 100}%`);
    time.textContent = `${fmt(t)} / ${fmt(dur)}`;
    if (!steps) return;
    let cur = -1;
    marks.forEach((m, i) => { if (m.ms <= t + 50) cur = i; });
    [...steps.children].forEach((c, i) => c.classList.toggle("on", i === cur));
  }

  play.addEventListener("click", () => {
    const p = el.player;
    if (!p) return;
    if (playing) p.pause();
    else { if (ms >= dur - 60) p.seek(0); p.play(); }
  });
  let drag = false;
  const at = (x: number) => Math.max(0, Math.min(dur, ((x - ruler.getBoundingClientRect().left) / ruler.clientWidth) * dur));
  ruler.addEventListener("pointerdown", (e) => {
    const p = el.player;
    if (!p) return;
    const mk = (e.target as HTMLElement).closest<HTMLElement>(".mk");
    p.pause();
    if (mk) { p.seek(Number(mk.dataset.ms) + 300); return; }
    drag = true;
    ruler.setPointerCapture(e.pointerId);
    p.seek(at(e.clientX));
  });
  ruler.addEventListener("pointermove", (e) => { if (drag) el.player?.seek(at(e.clientX)); });
  ruler.addEventListener("pointerup", () => (drag = false));
  ruler.addEventListener("keydown", (e) => {
    const d = { ArrowLeft: -500, ArrowRight: 500 }[e.key];
    if (d && el.player) { e.preventDefault(); el.player.pause(); el.player.seek(Math.max(0, Math.min(dur, ms + d))); }
  });
}
