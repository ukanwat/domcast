// The hero workbench: a <domcast-player> with a live DOM inspector and a timeline ruler.
// Everything shown is read from the replay itself, through the player's public API:
//   - the tree is the replay iframe's real DOM at the current time (onFrame ctx.doc),
//   - node ids are the recording's own ids (ctx.byId), the same `n24` that `domcast inspect` prints,
//   - outlines come from player.rect(id), clicks from meta().clicks, hits from player.search().
// Modes: Inspect (hover/click to pick nodes), Select (select and copy the replay's text),
// Edit (designMode in the replay; local only, the file is untouched).
export type Player = {
  seek(ms: number): Promise<void>;
  play(): void;
  pause(): void;
  setCopyMode(on: boolean): void;
  search(q: string): { ms: number; nodeId: number; snippet: string }[];
  rect(sel: string | number): { visible: boolean; screen: { x: number; y: number; w: number; h: number }; w: number; h: number } | null;
  onFrame(fn: (ms: number, ctx: { ms: number; doc: Document; byId: (id: number) => Node | null }) => void): () => void;
  on(ev: "time" | "state", fn: (e: any) => void): () => void;
  meta(): { durationMs: number; clicks: { ms: number; nodeId?: number; selector?: string; label?: string }[] };
  injectCSS(css: string): () => void;
};
export type PlayerEl = HTMLElement & { player: Player | null };

export function loaded(el: PlayerEl): Promise<Player> {
  return el.player
    ? Promise.resolve(el.player)
    : new Promise((r) => el.addEventListener("load", () => r(el.player!), { once: true }));
}

const SKIP = new Set(["SCRIPT", "STYLE", "LINK", "META", "HEAD", "NOSCRIPT", "TEMPLATE"]);
const fmt = (ms: number) => {
  const s = Math.max(0, ms) / 1000;
  return `${String(Math.floor(s / 60)).padStart(2, "0")}:${(s % 60).toFixed(2).padStart(5, "0")}`;
};
const esc = (s: string) => s.replace(/[&<>"]/g, (c) => `&${{ "&": "amp", "<": "lt", ">": "gt", '"': "quot" }[c]};`);

export function mountBench(root: HTMLElement) {
  const el = root.querySelector<PlayerEl>("domcast-player")!;
  const stage = root.querySelector<HTMLElement>(".stage")!;
  const tree = root.querySelector<HTMLElement>(".tree")!;
  const foot = root.querySelector<HTMLElement>(".insp-f")!;
  const atEl = root.querySelector<HTMLElement>("[data-at]")!;
  const countEl = root.querySelector<HTMLElement>("[data-nodes]")!;
  const ruler = root.querySelector<HTMLElement>(".ruler")!;
  const timeEl = root.querySelector<HTMLElement>(".time b")!;
  const playBtn = root.querySelector<HTMLButtonElement>(".play")!;
  const findIn = root.querySelector<HTMLInputElement>(".find input")!;
  const findCount = root.querySelector<HTMLElement>(".find .count")!;
  const hover = mk("hl"), pin = mk("hl pin");
  stage.append(hover, pin);

  let p: Player;
  let doc: Document | null = null;
  let ids = new Map<Node, number>();
  let rows = new Map<Node, HTMLElement>();
  let dirty = true;
  let byId: (id: number) => Node | null = () => null;
  let queued = 0;
  let mo: MutationObserver | null = null;
  let changed = new Set<Node>();
  let hovered: Element | null = null;
  let picked: Element | null = null;
  let mode: "inspect" | "select" | "edit" = "inspect";
  let ms = 0, dur = 1, playing = false;
  let hits: { ms: number; nodeId: number }[] = [];
  let hitIdx = -1;

  function mk(cls: string) {
    const d = document.createElement("div");
    d.className = cls;
    d.innerHTML = '<span class="tag"></span>';
    return d;
  }

  // ---- node ids: the recording's own ids, read back through byId ----
  function mapIds(byId: (id: number) => Node | null) {
    ids = new Map();
    for (let id = 1, miss = 0; miss < 400 && id < 20000; id++) {
      const n = byId(id);
      if (n) { ids.set(n, id); miss = 0; } else miss++;
    }
  }

  function label(e: Element) {
    const t = e.tagName.toLowerCase();
    const id = e.id ? `#${e.id}` : "";
    const cls = !id && e.classList.length ? "." + [...e.classList].filter((c) => !c.startsWith("dc-")).slice(0, 2).join(".") : "";
    return t + id + (cls === "." ? "" : cls);
  }

  // ---- tree ----
  function render() {
    if (!doc?.body) return;
    rows = new Map();
    const ul = document.createElement("ul");
    let n = 0;
    const walk = (node: Element, into: HTMLElement, depth: number) => {
      const li = document.createElement("li");
      const row = document.createElement("div");
      row.className = "row";
      const text = [...node.childNodes].filter((c) => c.nodeType === 3).map((c) => c.textContent!.trim()).join(" ").trim();
      const kids = [...node.children].filter((c) => !SKIP.has(c.tagName));
      const val = (node as HTMLInputElement).type === "checkbox" ? ((node as HTMLInputElement).checked ? " ✓" : " ☐") : "";
      const lab = label(node);
      const i = lab.search(/[#.]/);
      row.innerHTML =
        `<span class="t">${esc(i < 0 ? lab : lab.slice(0, i))}</span>${i < 0 ? "" : `<span class="a">${esc(lab.slice(i))}</span>`}` +
        `<span class="x">${esc(val + (text ? ` "${text.slice(0, 40)}"` : ""))}</span>` +
        `<span class="id">${ids.has(node) ? "n" + ids.get(node) : ""}</span>`;
      if (node === picked) row.classList.add("sel");
      row.addEventListener("mouseenter", () => show(node, false));
      row.addEventListener("mouseleave", () => show(null, false));
      row.addEventListener("click", () => pick(node));
      rows.set(node, row);
      n++;
      li.append(row);
      if (kids.length && depth < 14) {
        const sub = document.createElement("ul");
        for (const k of kids) walk(k, sub, depth + 1);
        li.append(sub);
      }
      into.append(li);
    };
    for (const k of [...doc.body.children].filter((c) => !SKIP.has(c.tagName))) walk(k, ul, 0);
    const top = tree.scrollTop;
    tree.replaceChildren(ul);
    tree.scrollTop = top;
    countEl.textContent = `${n} elements`;
    for (const c of changed) {
      let e: Node | null = c;
      while (e && !rows.has(e)) e = e.parentNode;
      if (e) rows.get(e)!.classList.add("flash");
    }
    changed.clear();
    if (picked && !picked.isConnected) pick(null);
    if (hovered) rows.get(hovered)?.classList.add("hov");
  }

  // ---- outlines over the replay ----
  function place(box: HTMLElement, node: Element | null) {
    const id = node && ids.get(node);
    const r = id ? p.rect(id) : null;
    if (!node || !r || !r.visible) { box.classList.remove("on"); return; }
    Object.assign(box.style, { left: `${r.screen.x}px`, top: `${r.screen.y}px`, width: `${r.screen.w}px`, height: `${r.screen.h}px` });
    const tag = box.querySelector<HTMLElement>(".tag")!;
    tag.innerHTML = `${esc(label(node))} <span>n${id} · ${Math.round(r.w)}×${Math.round(r.h)}</span>`;
    tag.classList.toggle("below", r.screen.y < 26);
    box.classList.add("on");
  }
  function show(node: Element | null, fromStage: boolean) {
    if (hovered) rows.get(hovered)?.classList.remove("hov");
    hovered = node;
    place(hover, node === picked ? null : node);
    if (node) {
      const row = rows.get(node);
      row?.classList.add("hov");
      if (fromStage && row) scrollRow(row);
    }
  }
  function scrollRow(row: HTMLElement) {
    const t = row.offsetTop - tree.offsetTop, h = tree.clientHeight;
    if (t < tree.scrollTop + 8 || t > tree.scrollTop + h - 40) tree.scrollTo({ top: t - h / 3, behavior: "smooth" });
  }
  function pick(node: Element | null) {
    if (picked) rows.get(picked)?.classList.remove("sel");
    picked = node;
    place(pin, node);
    if (node) {
      rows.get(node)?.classList.add("sel");
      const r = p.rect(ids.get(node) ?? -1);
      const text = (node.textContent || "").replace(/\s+/g, " ").trim();
      foot.innerHTML =
        `<div><span class="k">node </span><span class="v">n${ids.get(node) ?? "?"}</span><span class="k">  ${esc(label(node))}</span></div>` +
        `<div><span class="k">box  </span><span class="v">${r ? `${Math.round(r.w)}×${Math.round(r.h)} at ${fmt(ms)}` : "not visible"}</span></div>` +
        `<div><span class="k">text </span><span class="v">${esc(text ? `"${text.slice(0, 60)}${text.length > 60 ? "…" : ""}"` : "(none)")}</span></div>`;
    } else idle();
  }
  function idle() {
    foot.innerHTML =
      `<div class="k">Hover the replay. Click to pin a node.</div><div class="k">Ids are the recording's own, the same</div><div class="k">ones <span class="v">domcast inspect</span> prints.</div>`;
  }

  // ---- replay document: listen for hover/click and mutations ----
  function attach(d: Document) {
    doc = d;
    mo?.disconnect();
    mo = new MutationObserver((recs) => {
      for (const r of recs) changed.add(r.target);
      refresh();
    });
    mo.observe(d, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ["class", "value", "checked"] });
    d.addEventListener("mousemove", (e) => {
      if (mode !== "inspect") return;
      const t = e.target as Element;
      if (t && t.nodeType === 1 && t !== hovered && t !== d.documentElement && t !== d.body) show(t, true);
    });
    d.addEventListener("mouseleave", () => show(null, false));
    d.addEventListener("click", (e) => {
      if (mode !== "inspect") return;
      e.preventDefault();
      p.pause();
      const t = e.target as Element;
      pick(t === d.body || t === d.documentElement ? null : t);
    }, true);
    applyMode();
    dirty = true;
  }

  // Mutation records arrive after the frame hook has run, so re-read the tree on the next
  // animation frame rather than waiting for the next player frame (which may never come
  // while paused).
  function refresh() {
    dirty = true;
    if (queued) return;
    queued = requestAnimationFrame(() => {
      queued = 0;
      if (!dirty) return;
      dirty = false;
      mapIds(byId);
      render();
      if (picked) pick(picked.isConnected ? picked : null);
    });
  }

  function applyMode() {
    stage.dataset.mode = mode;
    for (const b of root.querySelectorAll<HTMLElement>(".modes button")) b.setAttribute("aria-pressed", String(b.dataset.mode === mode));
    // The iframe only receives pointer events in copy mode; inspect and edit need them too.
    p.setCopyMode(true);
    if (doc) {
      doc.designMode = mode === "edit" ? "on" : "off";
      doc.documentElement.style.cursor = mode === "inspect" ? "crosshair" : "";
      doc.documentElement.style.userSelect = mode === "inspect" ? "none" : "";
    }
    if (mode !== "inspect") show(null, false);
    if (mode === "edit") p.pause();
  }

  // ---- timeline ----
  const clickName = (c: { selector?: string; label?: string }) => {
    const t = c.label && c.label.length <= 24 ? `"${c.label}"` : c.selector && c.selector.length <= 24 ? c.selector : "";
    return t || "on the page";
  };
  function buildRuler() {
    const w = ruler.clientWidth || 600;
    const sec = dur / 1000;
    const step = w / sec < 34 ? 2 : 1; // seconds per label
    ruler.style.setProperty("--major", `${(w / sec) * step}px`);
    ruler.style.setProperty("--minor", `${w / sec / 4}px`);
    const parts = ['<div class="ticks"></div><div class="fill"></div>'];
    for (let s = 0; s <= sec + 1e-6; s += step) {
      if (s > 0 && (sec - s) * (w / sec) < 18) continue;
      parts.push(`<span class="lbl" style="left:${(s / sec) * 100}%">${s}s</span>`);
    }
    const side = (t: number) => (t / dur < 0.2 ? " l" : t / dur > 0.8 ? " r" : "");
    for (const c of p.meta().clicks)
      parts.push(`<button class="mk${side(c.ms)}" type="button" tabindex="-1" style="left:${(c.ms / dur) * 100}%" data-ms="${c.ms}" data-label="${fmt(c.ms)} click ${esc(clickName(c))}" aria-label="Seek to click on ${esc(c.selector || "")}"></button>`);
    for (const h of hits)
      parts.push(`<button class="mk hitmk${side(h.ms)}" type="button" tabindex="-1" style="left:${(h.ms / dur) * 100}%" data-ms="${h.ms}" data-node="${h.nodeId}" data-label="${fmt(h.ms)} “${esc(findIn.value)}” in n${h.nodeId}"></button>`);
    parts.push('<div class="head"></div>');
    ruler.innerHTML = parts.join("");
  }
  function setTime(t: number) {
    ms = t;
    ruler.style.setProperty("--x", `${(t / dur) * 100}%`);
    ruler.setAttribute("aria-valuenow", String(Math.round(t)));
    ruler.setAttribute("aria-valuetext", fmt(t));
    timeEl.textContent = fmt(t);
    atEl.textContent = fmt(t);
  }
  async function seekTo(t: number, pause = true) {
    if (pause) p.pause();
    await p.seek(Math.max(0, Math.min(dur, t)));
  }
  let dragging = false;
  const msAt = (x: number) => ((x - ruler.getBoundingClientRect().left) / ruler.clientWidth) * dur;
  ruler.addEventListener("pointerdown", (e) => {
    const mkEl = (e.target as HTMLElement).closest<HTMLElement>(".mk");
    if (mkEl) {
      seekTo(Number(mkEl.dataset.ms)).then(() => {
        const nid = Number(mkEl.dataset.node);
        if (nid && doc) {
          const n = [...ids].find(([, v]) => v === nid)?.[0];
          const host = n && (n.nodeType === 1 ? (n as Element) : n.parentElement);
          if (host) pick(host);
        }
      });
      return;
    }
    dragging = true;
    ruler.setPointerCapture(e.pointerId);
    seekTo(msAt(e.clientX));
  });
  ruler.addEventListener("pointermove", (e) => { if (dragging) seekTo(msAt(e.clientX)); });
  ruler.addEventListener("pointerup", () => (dragging = false));
  ruler.addEventListener("keydown", (e) => {
    const d = { ArrowLeft: -500, ArrowRight: 500, PageDown: -2000, PageUp: 2000 }[e.key];
    if (d) { e.preventDefault(); seekTo(ms + (e.shiftKey ? d / 5 : d)); }
    if (e.key === "Home") { e.preventDefault(); seekTo(0); }
    if (e.key === "End") { e.preventDefault(); seekTo(dur); }
  });
  playBtn.addEventListener("click", () => {
    if (playing) p.pause();
    else { if (ms >= dur - 50) p.seek(0); p.play(); }
  });

  // ---- search ----
  function runFind(jump: boolean) {
    const q = findIn.value.trim();
    hits = q.length > 1 ? p.search(q) : [];
    hitIdx = -1;
    findCount.textContent = q ? `${hits.length}` : "";
    buildRuler();
    if (jump && hits.length) nextHit(1);
  }
  function nextHit(d: number) {
    if (!hits.length) return;
    hitIdx = (hitIdx + d + hits.length) % hits.length;
    findCount.textContent = `${hitIdx + 1}/${hits.length}`;
    const h = hits[hitIdx];
    seekTo(h.ms).then(() => {
      const n = [...ids].find(([, v]) => v === h.nodeId)?.[0];
      const host = n && (n.nodeType === 1 ? (n as Element) : n.parentElement);
      if (host) pick(host);
    });
  }
  let ft = 0;
  findIn.addEventListener("input", () => { clearTimeout(ft); ft = window.setTimeout(() => runFind(false), 120); });
  findIn.addEventListener("keydown", (e) => {
    if (e.key === "Enter") { e.preventDefault(); if (hitIdx < 0) runFind(true); else nextHit(e.shiftKey ? -1 : 1); }
    if (e.key === "Escape") { findIn.value = ""; runFind(false); }
  });

  // ---- modes, keyboard ----
  for (const b of root.querySelectorAll<HTMLElement>(".modes button"))
    b.addEventListener("click", () => { mode = b.dataset.mode as typeof mode; applyMode(); });
  root.addEventListener("keydown", (e) => {
    const t = e.target as HTMLElement;
    if (t.matches("input, textarea") || e.metaKey || e.ctrlKey || e.altKey) return;
    const m = ({ i: "inspect", s: "select", e: "edit" } as const)[e.key.toLowerCase() as "i" | "s" | "e"];
    if (m && mode !== "edit") { mode = m; applyMode(); }
    if (e.key === "/" ) { e.preventDefault(); findIn.focus(); }
    if (e.key === " " && !t.matches("button")) { e.preventDefault(); playBtn.click(); }
  });

  // ---- wire up ----
  loaded(el).then((player) => {
    p = player;
    dur = p.meta().durationMs;
    const vp = (p.meta() as any).viewport;
    if (vp?.w && vp?.h) stage.style.aspectRatio = `${vp.w} / ${vp.h}`;
    const durEl = root.querySelector<HTMLElement>(".time .dur");
    if (durEl) durEl.textContent = ` / ${fmt(dur)}`;
    ruler.setAttribute("aria-valuemax", String(dur));
    buildRuler();
    new ResizeObserver(() => { buildRuler(); setTime(ms); place(pin, picked); }).observe(ruler);
    p.on("time", (e) => setTime(e.ms));
    p.on("state", (e) => { playing = e.playing; playBtn.setAttribute("aria-pressed", String(playing)); playBtn.setAttribute("aria-label", playing ? "Pause" : "Play"); });
    p.onFrame((t, ctx) => {
      byId = ctx.byId;
      if (ctx.doc !== doc) attach(ctx.doc);
      if (dirty) { dirty = false; mapIds(ctx.byId); render(); }
      if (hovered && !hovered.isConnected) show(null, false);
      if (hovered) place(hover, hovered === picked ? null : hovered);
      if (picked) place(pin, picked);
    });
    idle();
    root.dataset.ready = "";
    const start = Number(root.dataset.start || 0);
    if (root.hasAttribute("data-autoplay") && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
      // Play once from the start, then rest on a moment with the most to inspect.
      p.seek(0).then(() => p.play());
      const off = p.on("time", (e) => { if (e.ms >= dur - 30) { off(); p.pause(); p.seek(start || dur).then(pinDefault); } });
    } else p.seek(start).then(pinDefault);
  });

  // Rest on a pinned element, so the page shows what Inspect does before anyone hovers.
  function pinDefault() {
    const sel = root.dataset.pin;
    const n = sel && doc?.querySelector(sel);
    if (n && !picked) pick(n);
  }
}
