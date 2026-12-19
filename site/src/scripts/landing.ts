// Landing page behaviour. The hero player (show.ts) plays real files under rec/, made by the
// CLI (recordings/make.sh). All URLs are built from the base path, so the page only ever
// requests files under /domcast/.
import { mountShow } from "./show";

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
