// The hero: one recording (rec/release.dcast) the visitor can use straight away. Its text can be
// selected as it plays, the search field searches the whole recording, "Edit text" rewrites a text
// at every moment of the file, and "As text" lists what `domcast inspect` prints.
// Until someone touches it, it does those things by itself, once.
import { rectOf } from "./ops";
import { patchText, swapText } from "./patch-text";

type Ctx = { doc: Document; byId: (id: number) => Node | null };
type Player = {
  seek(ms: number): Promise<void>; play(): void; pause(): void;
  search(q: string): { ms: number; nodeId: number }[];
  cursor(): { x: number; y: number };
  injectCSS(css: string): () => void;
  meta(): { durationMs: number; viewport: { w: number; h: number }; clicks: { ms: number }[] };
  on(ev: "time" | "state", fn: (e: { ms: number; playing: boolean }) => void): () => void;
  onFrame(fn: (ms: number, ctx: Ctx) => void): () => void;
};
type PlayerEl = HTMLElement & { player: Player | null };

const START = 900; // the board has finished sliding in by then
const wait = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));
const fmt = (ms: number) => `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, "0")}`;

export async function mountHero(root: HTMLElement, base: string) {
  const $ = <T extends HTMLElement = HTMLElement>(k: string) => root.closest("section")!.querySelector<T>(`[data-h-${k}]`)!;
  const view = $("view"), pan = $("pan"), layer = $("layer");
  const playBtn = $<HTMLButtonElement>("play"), range = $<HTMLInputElement>("range"), ticks = $("ticks"), time = $("time");
  const query = $<HTMLInputElement>("query"), count = $("count"), editBtn = $<HTMLButtonElement>("edit"), textBtn = $<HTMLButtonElement>("text");
  const drawer = $("drawer"), file = $<HTMLAnchorElement>("file"), reset = $<HTMLButtonElement>("reset");
  const els = [...pan.querySelectorAll<PlayerEl>("domcast-player")];
  const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const original = root.dataset.src!, name = original.split("/").pop()!;

  let el = els[0], p!: Player, ctx: Ctx | null = null, offs: (() => void)[] = [];
  let bytes: ArrayBuffer, now = 0, playing = false, visible = false, wants = true, touched = false, again = 0;

  // ---- loading: the next file loads behind the current one, then they swap, so nothing flashes ----
  async function show(src: string, at: number) {
    const next = p ? els.find((e) => e !== el)! : el;
    const ready = new Promise((r) => next.addEventListener("load", r, { once: true }));
    next.removeAttribute("src"); // the same address again wouldn't load
    next.setAttribute("src", src);
    await ready;
    const q = next.player!;
    q.injectCSS("::selection{background:#dc2626;color:#fff}");
    let c: Ctx | null = null;
    const offFrame = q.onFrame((_ms, x) => { c = x; if (next === el) { ctx = x; frame(); } });
    await q.seek(at);
    for (const f of offs) f();
    el.player?.pause();
    if (next !== el) { el.classList.remove("on"); el = next; }
    el.classList.add("on");
    p = q; ctx = c; now = at;
    offs = [offFrame, q.on("time", (e) => onTime(e.ms)), q.on("state", (e) => {
      playing = e.playing;
      playBtn.setAttribute("aria-pressed", String(playing));
      playBtn.setAttribute("aria-label", playing ? "Pause" : "Play");
    })];
    range.max = String(q.meta().durationMs);
    onTime(at);
    listen();
  }

  function onTime(ms: number) {
    now = ms;
    const d = p.meta().durationMs;
    range.value = String(ms);
    root.style.setProperty("--at", String(ms / d));
    time.textContent = `${fmt(ms)} / ${fmt(d)}`;
    let cur: HTMLElement | null = null;
    for (const b of drawer.querySelectorAll<HTMLElement>("[data-ms]")) { b.classList.remove("on"); if (Number(b.dataset.ms) <= ms + 30) cur = b; }
    cur?.classList.add("on");
    clearTimeout(again);
    if (playing && ms >= d - 40) again = window.setTimeout(async () => { await p.seek(START); if (wants && visible) p.play(); }, 1400);
  }

  const play = () => { wants = true; box.hidden = true; if (visible && !reduce) p.play(); };
  const pause = () => { wants = false; clearTimeout(again); p.pause(); };

  // ---- on a narrow screen the page is wider than the view: follow the action ----
  let aim: number | null = null;
  const scale = () => pan.clientWidth / p.meta().viewport.w;
  function frame() {
    const over = pan.clientWidth - view.clientWidth;
    if (!p) return;
    if (over <= 1) { pan.style.transform = ""; return; }
    const x = aim ?? p?.cursor().x ?? 0;
    pan.style.transform = `translateX(${-Math.max(0, Math.min(over, x * scale() - view.clientWidth / 2))}px)`;
  }
  const aimAt = (x: number | null) => { aim = x; frame(); };

  // ---- boxes drawn on the replay ----
  const box = document.createElement("div");
  box.className = "h-box"; box.hidden = true;
  const caret = document.createElement("i");
  box.append(caret);
  layer.append(box);
  function place(r: DOMRect, kind: string) {
    const s = scale(), pad = 3;
    box.className = `h-box ${kind}`;
    Object.assign(box.style, { left: `${r.left * s - pad}px`, top: `${r.top * s - pad}px`, width: `${r.width * s + pad * 2}px`, height: `${r.height * s + pad * 2}px` });
    box.hidden = false;
  }

  // ---- search ----
  let hits: { ms: number; nodeId: number }[] = [], hit = -1;
  function search(q: string) {
    const seen = new Set<number>();
    hits = q.trim().length > 1 ? p.search(q.trim()).filter((h) => !seen.has(h.ms) && seen.add(h.ms)) : [];
    hit = -1;
    drawTicks();
    count.textContent = q.trim().length > 1 ? String(hits.length) : "";
    box.hidden = true;
  }
  function drawTicks() {
    const d = p.meta().durationMs;
    ticks.replaceChildren(
      ...p.meta().clicks.map((c) => tick(c.ms / d, "")), ...hits.map((h) => tick(h.ms / d, "hit")));
  }
  function tick(at: number, cls: string) { const i = document.createElement("i"); i.className = cls; i.style.left = `${at * 100}%`; return i; }
  // Go to the next match that is on screen.
  async function jump(dir = 1) {
    for (let n = 0; n < hits.length; n++) {
      hit = (hit + dir + hits.length) % hits.length;
      await p.seek(hits[hit].ms + 40);
      const r = rectOf(ctx?.byId(hits[hit].nodeId) || null), vp = p.meta().viewport;
      if (!r || r.width < 2 || r.bottom < 0 || r.right < 0 || r.top > vp.h || r.left > vp.w) continue;
      aimAt(r.left + r.width / 2);
      place(r, "found");
      count.textContent = `${hit + 1}/${hits.length}`;
      return;
    }
  }

  // ---- edit: type over a text, and it changes at every moment of the file ----
  const input = document.createElement("input");
  input.className = "h-input"; input.type = "text"; input.setAttribute("aria-label", "New text"); input.hidden = true;
  layer.append(input);
  let editing: { node: Text; from: string; all: { n: Text; was: string }[] } | null = null;
  const editMode = (on: boolean) => { editBtn.setAttribute("aria-pressed", String(on)); layer.classList.toggle("editing", on); if (!on) box.hidden = true; };

  function textAt(x: number, y: number): Text | null {
    const d = ctx?.doc as (Document & { caretPositionFromPoint?: (x: number, y: number) => { offsetNode: Node } | null }) | undefined;
    const n = d?.caretPositionFromPoint?.(x, y)?.offsetNode ?? d?.caretRangeFromPoint?.(x, y)?.startContainer;
    if (!n || n.nodeType !== 3 || !(n as Text).data.trim()) return null;
    const r = rectOf(n)!;
    return x >= r.left - 6 && x <= r.right + 6 && y >= r.top - 6 && y <= r.bottom + 6 ? (n as Text) : null;
  }
  const point = (e: MouseEvent) => { const b = layer.getBoundingClientRect(); return [(e.clientX - b.left) / scale(), (e.clientY - b.top) / scale()] as const; };

  function open(node: Text) {
    const from = node.data.trim(), all: { n: Text; was: string }[] = [];
    const walk = ctx!.doc.createTreeWalker(ctx!.doc.body, 4);
    for (let n = walk.nextNode() as Text | null; n; n = walk.nextNode() as Text | null) if (swapText(n.data, from, "\u0000") !== n.data) all.push({ n, was: n.data });
    editing = { node, from, all };
    input.value = from; input.hidden = false;
    typed();
  }
  function typed() {
    if (!editing) return;
    for (const t of editing.all) t.n.data = swapText(t.was, editing.from, input.value || "\u200b");
    const r = rectOf(editing.node);
    if (!r) return;
    place(r, "typing");
    const k = editing.node.data.indexOf(input.value) + (input.selectionStart ?? input.value.length);
    const g = editing.node.ownerDocument.createRange();
    g.setStart(editing.node, 0); g.setEnd(editing.node, Math.max(0, Math.min(k, editing.node.length)));
    caret.style.left = `${g.getBoundingClientRect().width * scale() + 2}px`;
    Object.assign(input.style, { left: box.style.left, top: box.style.top });
  }
  async function commit(keep = true) {
    if (!editing) return;
    const { from, all } = editing, to = input.value.trim();
    editing = null; input.hidden = true; box.hidden = true;
    if (!keep || !to || to === from) { for (const t of all) t.n.data = t.was; return; }
    bytes = await patchText(bytes, from, to);
    for (const b of drawer.querySelectorAll("[data-ms] span")) b.textContent = swapText(b.textContent!, from, to);
    const href = URL.createObjectURL(new Blob([bytes], { type: "application/octet-stream" }));
    await show(href, now);
    if (file.href.startsWith("blob:")) URL.revokeObjectURL(file.href);
    file.href = href; file.download = name.replace(".dcast", ".edited.dcast");
    file.querySelector("span")!.textContent = file.download;
    reset.hidden = false;
    search(query.value);
  }

  // ---- the visitor's hands ----
  // The first touch ends the self-running part, wherever it is, and puts back what it was doing.
  function take() {
    if (touched) return;
    touched = true;
    if (editing) { void commit(false); editMode(false); }
    ctx?.doc.getSelection()?.removeAllRanges();
    if (query.value) { query.value = ""; search(""); }
    aimAt(null);
  }
  function listen() {
    ctx?.doc.addEventListener("pointerdown", () => { take(); pause(); });
  }
  root.addEventListener("pointerdown", take, true);
  root.addEventListener("keydown", take, true);
  // Safari doesn't run our listener inside the replay's sandbox; the focus moving there says the same.
  addEventListener("blur", () => { if (document.activeElement === el) { take(); pause(); } });

  playBtn.addEventListener("click", () => { if (playing) pause(); else { wants = true; box.hidden = true; aimAt(null); p.play(); } });
  range.addEventListener("input", () => { box.hidden = true; aimAt(null); pause(); void p.seek(Number(range.value)); });
  let typing = 0;
  query.addEventListener("focus", () => pause());
  query.addEventListener("input", () => { clearTimeout(typing); typing = window.setTimeout(() => { search(query.value); void jump(); }, 160); });
  query.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); void jump(e.shiftKey ? -1 : 1).then(() => { if (!box.hidden) box.scrollIntoView({ block: "nearest" }); }); } });
  editBtn.addEventListener("click", async () => {
    const on = editBtn.getAttribute("aria-pressed") !== "true";
    if (!on) await commit(); else pause();
    editMode(on);
  });
  layer.addEventListener("pointermove", (e) => {
    if (editing) return;
    const t = textAt(...point(e));
    layer.style.cursor = t ? "text" : "default";
    if (t) place(rectOf(t)!, "hover"); else box.hidden = true;
  });
  layer.addEventListener("click", async (e) => {
    if (e.target === input) return;
    const at = point(e);
    if (editing) await commit();
    const t = textAt(...at);
    if (t) { open(t); input.focus({ preventScroll: true }); input.select(); typed(); }
  });
  input.addEventListener("input", typed);
  input.addEventListener("keyup", typed);
  input.addEventListener("blur", () => void commit());
  input.addEventListener("keydown", (e) => {
    if (e.key === "Escape") void commit(false);
    if (e.key === "Enter") { e.preventDefault(); void commit().then(() => { editMode(false); play(); }); }
  });
  textBtn.addEventListener("click", () => {
    drawer.hidden = !drawer.hidden;
    textBtn.setAttribute("aria-pressed", String(!drawer.hidden));
  });
  for (const b of drawer.querySelectorAll<HTMLElement>("[data-ms]")) b.addEventListener("click", () => { box.hidden = true; pause(); void p.seek(Number(b.dataset.ms)); });
  reset.addEventListener("click", async () => {
    reset.hidden = true;
    for (const b of drawer.querySelectorAll<HTMLElement>("[data-ms] span")) b.textContent = b.dataset.was!;
    bytes = await fetch(base + original).then((r) => r.arrayBuffer());
    await show(base + original, now);
    file.href = base + original; file.download = ""; file.querySelector("span")!.textContent = name;
    search(query.value);
  });
  new ResizeObserver(() => { if (p) frame(); if (editing) typed(); else box.hidden = true; }).observe(view);
  new IntersectionObserver((e) => {
    visible = e[0].isIntersecting;
    if (!p) return;
    if (!visible) p.pause(); else if (wants && !reduce) p.play();
  }, { threshold: 0.15 }).observe(view);

  // ---- start ----
  await customElements.whenDefined("domcast-player");
  bytes = await fetch(base + original).then((r) => r.arrayBuffer());
  await show(base + original, START);
  drawTicks();
  root.classList.add("ready");
  const find = (s: string) => {
    const w = ctx!.doc.createTreeWalker(ctx!.doc.body, 4);
    for (let n = w.nextNode() as Text | null; n; n = w.nextNode() as Text | null) if (n.data.includes(s) && (rectOf(n)?.width || 0) > 2) return n;
    return null;
  };
  // Select text the way a hand does: a letter at a time.
  async function sweep(n: Text, ms: number) {
    const sel = n.ownerDocument.getSelection()!, r = rectOf(n)!;
    aimAt(r.left + r.width / 2);
    for (let i = 1; i <= n.length && !touched; i++) { sel.setBaseAndExtent(n, 0, n, i); await wait(ms / n.length); }
  }

  if (reduce) { const n = find("Too little water"); if (n) await sweep(n, 0); return; }
  const over = () => touched;

  wants = false;
  await wait(500); if (over()) return;
  const warn = find("Too little water");
  if (warn) await sweep(warn, 900);
  await wait(1700); if (over()) return;
  ctx!.doc.getSelection()?.removeAllRanges();

  for (const c of "aldis") { query.value += c; await wait(110); if (over()) return; }
  search(query.value); await jump(); await wait(2000); if (over()) return;
  query.value = ""; search("");

  await p.seek(START); if (over()) return;
  const ship = find("Halcyon Reach");
  const title = [...ctx!.doc.querySelectorAll("*")].flatMap((e) => [...e.childNodes]).filter((n): n is Text => n.nodeType === 3 && (n as Text).data.trim() === "Halcyon Reach" && rectOf(n)!.width > 90)[0] || ship;
  if (title) {
    aimAt(rectOf(title)!.right);
    editMode(true); open(title);
    await wait(600);
    const step = async (v: string, ms: number) => { if (!editing || over()) return; input.value = v; input.setSelectionRange(v.length, v.length); typed(); await wait(ms); };
    for (let v = "Halcyon Reach"; v.length > 1;) await step((v = v.slice(0, -1)), 28);
    for (let i = 1; i <= 9; i++) await step("Moby Dick".slice(0, i), 90);
    await wait(700);
    if (over()) return;
    await commit();
    if (over()) return;
    editMode(false);
  }
  aimAt(null);
  play();
}
