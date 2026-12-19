// Landing page behaviour. The hero player (show.ts) plays real files under rec/, made by the
// CLI (recordings/make.sh). All URLs are built from the base path, so the page only ever
// requests files under /domcast/.
import { mountShow } from "./show";
import { mountOps } from "./ops";

const $$ = <T extends Element = HTMLElement>(sel: string) => [...document.querySelectorAll<T>(sel)];

// Theme toggle (shares the docs' key).
document.querySelector("button.theme")?.addEventListener("click", () => {
  const next = document.documentElement.dataset.theme === "dark" ? "light" : "dark";
  document.documentElement.dataset.theme = next;
  localStorage.setItem("domcast:theme", next);
});

// Scroll position as a playhead under the nav.
const progress = document.querySelector<HTMLElement>(".nav-progress")!;
const onScroll = () => {
  const max = document.documentElement.scrollHeight - innerHeight;
  progress.style.setProperty("--p", String(max > 0 ? scrollY / max : 0));
  progress.parentElement!.classList.toggle("scrolled", scrollY > 8);
};
addEventListener("scroll", onScroll, { passive: true });
onScroll();

// Copy buttons.
for (const box of $$("[data-copy]")) {
  const btn = box.querySelector("button")!;
  let t = 0;
  btn.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(box.dataset.copy || "");
    } catch {
      getSelection()?.selectAllChildren(box.querySelector("code")!);
    }
    btn.classList.add("done");
    clearTimeout(t);
    t = window.setTimeout(() => btn.classList.remove("done"), 1400);
  });
}

// Install tabs.
for (const b of $$("[data-get]")) {
  b.addEventListener("click", () => {
    for (const o of $$("[data-get]")) o.setAttribute("aria-selected", String(o === b));
    for (const p of $$("[data-pane-get]")) p.hidden = p.dataset.paneGet !== b.dataset.get;
  });
}

mountShow(document.getElementById("show")!);
mountOps(document.getElementById("bench2")!);

// Agent setup tabs.
for (const b of $$("[data-agent]")) {
  b.addEventListener("click", () => {
    for (const o of $$("[data-agent]")) o.setAttribute("aria-selected", String(o === b));
    for (const p of $$("[data-agent-pane]")) p.hidden = p.dataset.agentPane !== b.dataset.agent;
  });
}

// "How it works": the record step types itself out once, when it scrolls into view.
const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;
for (const term of $$("[data-type-lines]")) {
  const lines: string[] = JSON.parse(term.dataset.typeLines!);
  const out = term.querySelector(".tx")!;
  if (reduce) { out.textContent = lines.join("\n"); continue; }
  new IntersectionObserver(async (e, o) => {
    if (!e[0].isIntersecting) return;
    o.disconnect();
    const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
    out.textContent = "";
    for (const [i, line] of lines.entries()) {
      if (i === 0) for (const ch of line) { out.textContent += ch; await wait(28); }
      else { await wait(i === 1 ? 500 : 1400); out.textContent += line; }
      if (i < lines.length - 1) out.textContent += "\n";
    }
  }, { threshold: 0.6 }).observe(term);
}
