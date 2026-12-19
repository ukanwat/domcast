// "Everything you can do with a recording": one panel, a tab per operation. Each tab shows
// the command on the left and its real result on the right, from files under rec/ made by
// recordings/make.sh: the replay itself, live search through player.search(), the CLI's
// inspect output, the patched / redacted / newer file at the same moment, the frozen HTML
// page, and the MP4 export.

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
type Verb = { k: string; cmd: string; line: string; view: string };

export function mountOps(root: HTMLElement) {
  const base = root.dataset.base || "/";
  const verbs: Verb[] = JSON.parse(root.dataset.verbs!);
  const url = (f: string) => `${base}rec/${f}`;
  const q = <T extends HTMLElement>(s: string) => root.querySelector<T>(s)!;
  const el = q<PlayerEl>("domcast-player");
  const screen = q(".v-player"), pre = q<HTMLPreElement>(".v-pre"), frame = q<HTMLIFrameElement>(".v-frame"), video = q<HTMLVideoElement>(".v-video");
  const extra = q("[data-vextra]"), turn = q("[data-vturn]");
  let token = 0, visible = false, current = "";
  let offs: (() => void)[] = [];
  const cache: Record<string, Promise<string>> = {};
  const text = (f: string) => (cache[f] ??= fetch(url(f)).then((r) => r.text()));

  new IntersectionObserver((e) => {
    visible = e[0].isIntersecting;
    if (visible && !current) show(verbs[0].k);
    if (!visible) { el.player?.pause(); video.pause(); }
  }, { threshold: 0.2 }).observe(root);

  const load = (file: string) =>
    new Promise<Player>((res) => {
      if (el.getAttribute("src") === url(file) && el.player) return res(el.player);
      el.addEventListener("load", () => res(el.player!), { once: true });
      el.setAttribute("src", url(file));
    });

  function only(which: HTMLElement) {
    for (const n of [screen, pre, frame, video]) n.hidden = n !== which;
  }
  function clearOverlays() {
    for (const o of screen.querySelectorAll(".hitbox, .dbox")) o.remove();
    for (const f of offs) f();
    offs = [];
    extra.replaceChildren();
    turn.hidden = true;
  }
  function chip(label: string, on: boolean, onClick: () => void) {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "vchip";
    b.textContent = label;
    b.setAttribute("aria-pressed", String(on));
    b.addEventListener("click", () => {
      for (const c of extra.querySelectorAll(".vchip")) c.setAttribute("aria-pressed", String(c === b));
      onClick();
    });
    return b;
  }

  async function show(k: string) {
    const v = verbs.find((x) => x.k === k)!;
    const my = ++token;
    current = k;
    for (const b of root.querySelectorAll<HTMLElement>("[data-verb]")) b.setAttribute("aria-selected", String(b.dataset.verb === k));
    q("[data-vcmd]").textContent = `$ ${v.cmd}`;
    q("[data-vline]").textContent = v.line;
    clearOverlays();
    el.player?.pause();
    video.pause();
    const setUrl = (s: string) => (q("[data-vurl]").textContent = s);

    if (v.view === "player") {
      only(screen); setUrl("agent-run.dcast");
      const p = await load("agent-run.dcast");
      if (my !== token) return;
      await p.seek(0);
      if (visible) p.play();
    } else if (v.view === "search") {
      only(screen); setUrl("agent-run.dcast · search");
      const p = await load("agent-run.dcast");
      if (my !== token) return;
      searchUi(p, "Find a window", my);
    } else if (v.view === "inspect") {
      only(pre); setUrl("$ domcast inspect agent-run.dcast");
      const t = await text("agent-run.inspect.txt");
      if (my !== token) return;
      pre.textContent = t.trim();
    } else if (v.view === "patch" || v.view === "redact") {
      only(screen);
      const [a, b, at, la, lb] = v.view === "patch"
        ? ["release.dcast", "release.patched.dcast", 900, "as recorded", "patched"]
        : ["signup-form.dcast", "signup-form.redacted.dcast", -1, "as recorded", "redacted"];
      const go = async (f: string, label: string) => {
        setUrl(f);
        const p = await load(f);
        if (my !== token) return;
        await p.seek(at === -1 ? p.meta().durationMs : (at as number));
        turn.textContent = label;
        turn.hidden = label === la;
      };
      extra.append(chip(la as string, false, () => go(a as string, la as string)), chip(lb as string, true, () => go(b as string, lb as string)));
      await go(b as string, lb as string);
    } else if (v.view === "diff") {
      only(screen);
      const d = await fetch(url("docs-v3-v4.json")).then((r) => r.json());
      const go = async (f: string, newer: boolean) => {
        setUrl(f);
        for (const o of screen.querySelectorAll(".dbox")) o.remove();
        const p = await load(f);
        if (my !== token) return;
        let byId: ((id: number) => Node | null) | null = null;
        const off = p.onFrame((_m, ctx) => { byId = ctx.byId; });
        await p.seek(0);
        off();
        drawDiff(d, byId, newer, p.meta().viewport.w);
      };
      extra.append(chip("v3", false, () => go("docs-v3.dcast", false)), chip("v4", true, () => go("docs-v4.dcast", true)));
      const s = document.createElement("p");
      s.className = "vnote";
      s.textContent = `${d.summary.added} added · ${d.summary.removed} removed · ${d.summary.text} text edits`;
      extra.append(s);
      await go("docs-v4.dcast", true);
    } else if (v.view === "freeze") {
      only(frame); setUrl("page.html · static, no scripts");
      if (!frame.src) frame.src = url("agent-run.frozen.html");
      fitFrame();
    } else if (v.view === "export") {
      only(video); setUrl("agent-run.mp4 · pixels");
      if (!video.src) video.src = url("agent-run.mp4");
      if (visible) video.play().catch(() => {});
      const s = document.createElement("p");
      s.className = "vnote";
      s.innerHTML = `<b>agent-run.dcast</b> ${sizes["agent-run.dcast"] || ""} &nbsp;·&nbsp; <b>agent-run.mp4</b> ${sizes["agent-run.mp4"] || ""}`;
      extra.append(s);
    }
  }

  // The frozen page is laid out at the recording's viewport (1280×800) and scaled to the panel,
  // so it looks the way it did, not like a narrow mobile layout.
  function fitFrame() {
    const box = frame.parentElement!;
    const s = box.clientWidth / 1280;
    Object.assign(frame.style, { width: "1280px", height: "800px", transform: `scale(${s})` });
  }
  new ResizeObserver(() => { if (!frame.hidden) fitFrame(); }).observe(frame.parentElement!);

  // Search the recording's text across time; each hit is a moment you can jump to, and the
  // matching element is outlined in the replay.
  function searchUi(p: Player, initial: string, my: number) {
    const box = document.createElement("label");
    box.className = "vsearch";
    box.innerHTML = `<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true"><circle cx="7" cy="7" r="4.5"/><path d="m10.5 10.5 3 3" stroke-linecap="round"/></svg><input type="search" aria-label="Search the recording" /><span class="n"></span>`;
    const input = box.querySelector("input")!;
    input.value = initial;
    const list = document.createElement("div");
    list.className = "hits";
    extra.append(box, list);
    let byId: ((id: number) => Node | null) | null = null;
    offs.push(p.onFrame((_m, ctx) => { byId = ctx.byId; }));
    const run = () => {
      const hits = input.value.trim().length > 1 ? p.search(input.value.trim()) : [];
      // one hit per moment is enough to navigate by
      const seen = new Set<number>();
      const moments = hits.filter((h) => { const t = Math.round(h.ms / 250); if (seen.has(t)) return false; seen.add(t); return true; }).slice(0, 6);
      box.querySelector(".n")!.textContent = `${hits.length}`;
      list.replaceChildren(...moments.map((h) => {
        const b = document.createElement("button");
        b.type = "button";
        b.innerHTML = `<b>${(h.ms / 1000).toFixed(1)}s</b> `;
        b.append(h.snippet.length > 46 ? h.snippet.slice(0, 45) + "…" : h.snippet);
        b.addEventListener("click", () => jump(h));
        return b;
      }));
      if (moments[0]) jump(moments[0]);
    };
    const jump = async (h: { ms: number; nodeId: number }) => {
      if (my !== token) return;
      await p.seek(h.ms + 50);
      for (const o of screen.querySelectorAll(".hitbox")) o.remove();
      const n = byId?.(h.nodeId);
      const r = rectOf(n || null);
      if (!r) return;
      const s = screen.clientWidth / p.meta().viewport.w;
      const o = document.createElement("div");
      o.className = "hitbox";
      Object.assign(o.style, { left: `${r.left * s - 3}px`, top: `${r.top * s - 3}px`, width: `${r.width * s + 6}px`, height: `${r.height * s + 6}px` });
      screen.append(o);
    };
    let t = 0;
    input.addEventListener("input", () => { clearTimeout(t); t = window.setTimeout(run, 150); });
    run();
  }

  function drawDiff(d: { changes: { op: string; a_id?: number; b_id?: number }[] }, byId: ((id: number) => Node | null) | null, newer: boolean, vw: number) {
    if (!byId) return;
    const s = screen.clientWidth / vw;
    const tag: Record<string, string> = { added: "added", removed: "removed", text: "reworded" };
    for (const c of d.changes) {
      if (newer ? c.op === "removed" : c.op !== "removed") continue;
      const id = newer ? c.b_id : c.a_id;
      const r = id ? rectOf(byId(id)) : null;
      if (!r || r.width < 2 || r.height < 2) continue;
      const b = document.createElement("div");
      b.className = `dbox ${c.op}`;
      b.dataset.tag = tag[c.op] || c.op;
      Object.assign(b.style, { left: `${r.left * s}px`, top: `${r.top * s}px`, width: `${r.width * s}px`, height: `${r.height * s}px` });
      screen.append(b);
    }
  }

  const sizes: Record<string, string> = {};
  const kb = (n: number) => (n < 1048576 ? `${Math.round(n / 1024)} KB` : `${(n / 1048576).toFixed(1)} MB`);
  for (const f of ["agent-run.dcast", "agent-run.mp4"]) {
    fetch(url(f), { method: "HEAD" }).then((r) => { const n = Number(r.headers.get("content-length")); if (n) sizes[f] = kb(n); }).catch(() => {});
  }

  for (const b of root.querySelectorAll<HTMLElement>("[data-verb]")) b.addEventListener("click", () => show(b.dataset.verb!));
}

export function rectOf(n: Node | null): DOMRect | null {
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
