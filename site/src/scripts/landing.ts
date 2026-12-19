// Landing page behaviour. Every demo talks to <domcast-player> (public/assets/player.min.js)
// through its .player API, and every file it shows is a real file under rec/, made by the CLI
// (see site/recordings/). All URLs are built from the base path, so the page only ever
// requests files under /domcast/.
import { loaded, mountBench, type PlayerEl } from "./bench";

const base = document.body.dataset.base || "/";
const url = (path: string) => base + path;
const $ = <T extends Element = HTMLElement>(sel: string) => document.querySelector(sel) as T;
const $$ = <T extends Element = HTMLElement>(sel: string) => [...document.querySelectorAll<T>(sel)];
const el = (tag: string, cls: string, text = "") => Object.assign(document.createElement(tag), { className: cls, textContent: text });

// Theme toggle (shares the docs' key).
$("button.theme")?.addEventListener("click", () => {
  const next = document.documentElement.dataset.theme === "dark" ? "light" : "dark";
  document.documentElement.dataset.theme = next;
  localStorage.setItem("domcast:theme", next);
});

// Scroll position as a playhead under the nav.
const progress = $(".nav-progress");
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
      // Clipboard can be unavailable (insecure context, permissions): select the text instead.
      getSelection()?.selectAllChildren(box.querySelector("code")!);
    }
    btn.classList.add("done");
    clearTimeout(t);
    t = window.setTimeout(() => btn.classList.remove("done"), 1400);
  });
}

// File sizes come from the files, so the page can't drift from rec/.
const kb = (n: number) => (n < 10240 ? `${(n / 1024).toFixed(1)} KB` : `${Math.round(n / 1024)} KB`);
for (const s of $$("[data-size-of]")) {
  fetch(url(s.dataset.sizeOf!), { method: "HEAD" })
    .then((r) => Number(r.headers.get("content-length")))
    .then((n) => { if (n) s.textContent = kb(n); })
    .catch(() => {});
}

// Players load when they come near the viewport; stills park at data-at.
const near = new IntersectionObserver((entries) => {
  for (const e of entries) {
    if (!e.isIntersecting) continue;
    near.unobserve(e.target);
    const p = e.target as PlayerEl;
    if (p.dataset.at) p.addEventListener("load", () => p.player?.seek(Number(p.dataset.at)), { once: true });
    p.setAttribute("src", url(p.dataset.src!));
  }
}, { rootMargin: "600px" });
for (const p of $$<PlayerEl>("domcast-player[data-src]")) near.observe(p);

// Hero workbench.
mountBench($("#bench"));

// Light colouring for CLI output: quoted strings, node ids, times, failures.
function colour(text: string): Node[] {
  const out: Node[] = [];
  const re = /("(?:[^"\\\n]|\\.)*")(\s*:)?|(\[n\d+\]|\[node=n\d+\]|@\d+\.\d+s)|(-> [45]\d\d|-> 0 )/g;
  let last = 0;
  for (const m of text.matchAll(re)) {
    out.push(document.createTextNode(text.slice(last, m.index)));
    out.push(el("span", m[4] ? "del" : m[3] ? "h" : m[2] ? "c" : "s", m[0]));
    last = m.index! + m[0].length;
  }
  out.push(document.createTextNode(text.slice(last)));
  return out;
}
for (const pre of $$("pre[data-file]")) {
  fetch(url("rec/" + pre.dataset.file)).then((r) => r.text()).then((t) => {
    const head = pre.dataset.cmd ? [el("span", "c", `$ ${pre.dataset.cmd}\n\n`)] : [];
    pre.replaceChildren(...head, ...colour(t));
  });
}

// Tabs that switch panes.
for (const b of $$("[data-pane]")) {
  b.addEventListener("click", () => {
    for (const o of b.parentElement!.querySelectorAll<HTMLElement>("[data-pane]")) {
      o.setAttribute("aria-selected", String(o === b));
      document.getElementById(o.dataset.pane!)!.hidden = o !== b;
    }
  });
}

// §1 anatomy: decode todo.dcast here, exactly as SCHEMA.md §1 describes.
(async () => {
  const box = $("#anatomy");
  if (!box) return;
  const buf = await fetch(url("rec/" + box.dataset.file)).then((r) => r.arrayBuffer());
  const bytes = new Uint8Array(buf);
  const view = new DataView(buf);
  const metaLen = view.getUint32(8, true);
  const flags = view.getUint32(12, true);
  const hex = (a: number, b: number) => [...bytes.slice(a, b)].map((x) => x.toString(16).padStart(2, "0")).join(" ");
  const flagNames = [[1, "audio"], [2, "trace"], [4, "sanitized"]].filter(([f]) => flags & (f as number)).map(([, n]) => n).join(", ") || "none";
  $("#anat-hex").replaceChildren(
    el("span", "s", hex(0, 8)), el("span", "c", `  magic "DCAST" v1\n`),
    el("span", "s", hex(8, 12)), el("span", "c", `  meta_len ${metaLen.toLocaleString("en")}\n`),
    el("span", "s", hex(12, 16)), el("span", "c", `  flags ${flagNames}`),
  );
  const json = await new Response(new Blob([bytes.slice(16, 16 + metaLen)]).stream().pipeThrough(new DecompressionStream("gzip"))).text();
  const doc = JSON.parse(json);
  const kinds: Record<string, number> = {};
  for (const e of doc.events) kinds[e[1]] = (kinds[e[1]] || 0) + 1;
  const m = doc.meta;
  $("#anat-json").replaceChildren(...colour(
    `{ "v": ${doc.v},\n  "meta": { "durationMs": ${m.durationMs},\n            "pages": [ ${m.pages.length} ], "markers": [ ${(m.markers || []).length} ], … },\n` +
    `  "events": [ ${doc.events.length} ]  ${Object.entries(kinds).map(([k, n]) => `${k}×${n}`).join(" ")}\n` +
    `  "assets": { ${Object.keys(doc.assets).length} } }\n\n` +
    `${json.length.toLocaleString("en")} bytes of JSON, ${metaLen.toLocaleString("en")} gzipped`,
  ));
  const assets = Object.entries(doc.assets as Record<string, { len: number; mime: string }>);
  const tail = bytes.length - 16 - metaLen;
  $("#anat-assets").replaceChildren(...colour(
    (assets.length
      ? assets.slice(0, 7).map(([h, a]) => `${h} ${a.mime.replace(/^(image|font|text)\//, "")} ${kb(a.len)}`).join("\n") + (assets.length > 7 ? `\n… ${assets.length - 7} more` : "")
      : "(none: this recording has no images or fonts)") +
    `\n\n${assets.length} assets, keyed by sha-256, ${kb(tail)}`,
  ));
})();

// §2 agent: the steps it marked, as seek buttons.
const agent = $<PlayerEl>("#agent");
if (agent) {
  loaded(agent).then((p) => {
    const bar = $("#agent-steps");
    const ms: { ms: number; name: string; label?: string }[] = (p.meta() as any).markers || [];
    for (const [i, mk] of ms.entries()) {
      const b = el("button", "", "") as HTMLButtonElement;
      b.type = "button";
      b.innerHTML = `<b>${i + 1}</b>`;
      b.append(mk.label || mk.name);
      b.addEventListener("click", () => { p.pause(); p.seek(mk.ms + 400); });
      bar.append(b);
    }
  });
}

// §4 redact: switch between the original and the patched file, at the same moment.
const redact = $<PlayerEl>("#redact");
for (const b of $$("[data-redact]")) {
  b.addEventListener("click", () => {
    for (const o of $$("[data-redact]")) o.setAttribute("aria-selected", String(o === b));
    const f = b.dataset.redact!;
    $("#redact-count").textContent = f.includes("redacted") ? "0 names or emails left in the file" : "the recording as made";
    redact.dataset.at = "4200";
    redact.addEventListener("load", () => redact.player?.seek(4200), { once: true });
    redact.setAttribute("src", url("rec/" + f));
  });
}

// §5 diff: outline what `domcast diff --json` reports, on both versions.
(async () => {
  const a = $<PlayerEl>("#diff-a"), b = $<PlayerEl>("#diff-b");
  if (!a || !b) return;
  const d = await fetch(url("rec/glob.diff.json")).then((r) => r.json());
  const s = d.summary || {};
  $("#diff-tally").textContent = `${s.added ?? 0} added · ${s.removed ?? 0} removed · ${s.changed ?? 0} changed · ${s.text ?? 0} text edits, as elements, not pixels`;
  const body = (c: any) => typeof c.path === "string" && c.path.startsWith("html > body");
  const mark = async (pe: PlayerEl, side: "a" | "b") => {
    const p = await loaded(pe);
    await p.seek(p.meta().durationMs);
    const stage = pe.parentElement!;
    const draw = () => {
      for (const o of stage.querySelectorAll(".dbox")) o.remove();
      for (const c of d.changes.filter(body)) {
        const id = c[`${side}_id`];
        if (!id || (side === "a" && c.op === "added") || (side === "b" && c.op === "removed")) continue;
        const r = p.rect(id);
        if (!r || !r.visible || r.screen.w < 2) continue;
        const o = el("div", `dbox ${c.op}`);
        Object.assign(o.style, { left: `${r.screen.x}px`, top: `${r.screen.y}px`, width: `${r.screen.w}px`, height: `${r.screen.h}px` });
        stage.append(o);
      }
    };
    draw();
    new ResizeObserver(draw).observe(stage);
  };
  mark(a, "a");
  mark(b, "b");
})();

// §6 frozen page: the exported file, shown as-is in a sandbox (no scripts; it has its own CSP).
const frozen = $<HTMLIFrameElement>("#frozen");
if (frozen) {
  new IntersectionObserver((e, o) => {
    if (!e[0].isIntersecting) return;
    o.disconnect();
    fetch(url("rec/docs.frozen.html")).then((r) => r.text()).then((h) => (frozen.srcdoc = h));
  }, { rootMargin: "400px" }).observe(frozen);
}
