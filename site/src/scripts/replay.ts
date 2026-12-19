// A big replay with a timeline: <figure class="rp"> holding a <domcast-player>, a play button,
// a ruler with the recording's own markers (the steps an agent marked with `domcast mark`)
// and its clicks, and a row of step buttons. Plays when it scrolls into view.
import { loaded, type PlayerEl } from "./bench";

const fmt = (ms: number) => {
  const s = Math.max(0, ms) / 1000;
  return `${Math.floor(s / 60)}:${(s % 60).toFixed(1).padStart(4, "0")}`;
};
const esc = (s: string) => s.replace(/[&<>"]/g, (c) => `&${{ "&": "amp", "<": "lt", ">": "gt", '"': "quot" }[c]};`);

export function mountReplay(fig: HTMLElement, url: (p: string) => string) {
  const el = fig.querySelector<PlayerEl>("domcast-player")!;
  const ruler = fig.querySelector<HTMLElement>(".ruler")!;
  const play = fig.querySelector<HTMLButtonElement>(".play")!;
  const time = fig.querySelector<HTMLElement>(".time")!;
  const steps = fig.querySelector<HTMLElement>(".rp-steps");
  let dur = 1, ms = 0, playing = false, started = false;

  new IntersectionObserver((e, o) => {
    if (!e[0].isIntersecting) return;
    o.disconnect();
    el.setAttribute("src", url(el.dataset.src!));
  }, { rootMargin: "300px" }).observe(fig);

  loaded(el).then((p) => {
    const meta = p.meta() as any;
    dur = meta.durationMs;
    const vp = meta.viewport;
    fig.querySelector<HTMLElement>(".rp-stage")!.style.aspectRatio = `${vp.w} / ${vp.h}`;
    const marks: { ms: number; label: string; kind: string }[] = [
      ...(meta.markers || []).map((m: any) => ({ ms: m.ms, label: m.label || m.name, kind: "step" })),
      ...JSON.parse(fig.dataset.marks || "[]"),
    ].sort((a, b) => a.ms - b.ms);
    const build = () => {
      ruler.innerHTML =
        '<div class="ticks"></div><div class="fill"></div>' +
        marks.map((m, i) => `<button type="button" class="mk ${m.kind}" style="left:${(m.ms / dur) * 100}%" data-ms="${m.ms}" data-label="${esc(m.label)}" aria-label="Go to ${esc(m.label)}">${m.kind === "step" ? marks.filter((x) => x.kind === "step").indexOf(m) + 1 : "!"}</button>`).join("") +
        '<div class="head"></div>';
      const w = ruler.clientWidth || 800;
      ruler.style.setProperty("--major", `${w / (dur / 1000)}px`);
      ruler.style.setProperty("--minor", `${w / (dur / 1000) / 4}px`);
    };
    build();
    new ResizeObserver(build).observe(ruler);
    if (steps) {
      steps.replaceChildren(...marks.map((m, i) => {
        const b = document.createElement("button");
        b.type = "button";
        b.className = m.kind;
        b.innerHTML = `<b>${m.kind === "step" ? marks.filter((x) => x.kind === "step").indexOf(m) + 1 : "!"}</b>${esc(m.label)}`;
        b.addEventListener("click", () => { p.pause(); p.seek(m.ms + 300); });
        return b;
      }));
    }
    const set = (t: number) => {
      ms = t;
      ruler.style.setProperty("--x", `${(t / dur) * 100}%`);
      time.textContent = `${fmt(t)} / ${fmt(dur)}`;
      if (steps) {
        let cur = -1;
        marks.forEach((m, i) => { if (m.ms <= t + 50) cur = i; });
        [...steps.children].forEach((c, i) => c.classList.toggle("on", i === cur));
      }
    };
    p.on("time", (e) => set(e.ms));
    p.on("state", (e) => { playing = e.playing; play.setAttribute("aria-pressed", String(playing)); });
    play.addEventListener("click", () => { if (playing) p.pause(); else { if (ms >= dur - 60) p.seek(0); p.play(); } });
    let drag = false;
    const at = (x: number) => Math.max(0, Math.min(dur, ((x - ruler.getBoundingClientRect().left) / ruler.clientWidth) * dur));
    ruler.addEventListener("pointerdown", (e) => {
      const mk = (e.target as HTMLElement).closest<HTMLElement>(".mk");
      p.pause();
      if (mk) { p.seek(Number(mk.dataset.ms) + 300); return; }
      drag = true; ruler.setPointerCapture(e.pointerId); p.seek(at(e.clientX));
    });
    ruler.addEventListener("pointermove", (e) => { if (drag) p.seek(at(e.clientX)); });
    ruler.addEventListener("pointerup", () => (drag = false));
    set(0);
    // Play through when first seen (unless the reader prefers less motion), then loop.
    const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (!reduce && !started) { started = true; p.play(); }
    p.on("time", (e) => { if (e.ms >= dur - 30 && fig.hasAttribute("data-loop") && !reduce) setTimeout(() => { p.seek(0); p.play(); }, 1500); });
  });
}
