// The streaming section: two browser windows on one clock. A static page has no remote browser,
// so this replays one real `domcast rec --stream` session (rec/stream-session.bin, made by
// recordings/stream.mjs):
//   - the source is the real app in an iframe, given the input the recorded page got, when it got it;
//   - the copy is the unchanged live player (player-live.min.js), reading the recorded WebSocket
//     frames as they arrived then, NET ms later.
// The delay under the windows is the player's own: from the page's change to its place on screen
// here. Nothing of this loads until the section is near.
type Entry = [number, string, ...(string | number)[]];
type Data = { hello: Record<string, unknown>; t0: number; viewport: { width: number; height: number }; log: Entry[]; frames: { at: number; data: ArrayBuffer }[] };
type LivePlayer = { destroy(): void; trace(): { frames: { emit: number; arrived: number; applied: number }[] }; cursor?(): { x: number; y: number; pressed?: boolean } | null };
type App = Window & { slackwater?: { play(log: Entry[], t0: number, on: (x: number, y: number, k: string) => void): (ms: number) => boolean } };

const NET = 40; // simulated one-way network, ms
const ARROW = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M5.5 2.5v16.2l3.9-3.7 2.6 6.1 2.9-1.2-2.6-6h5.6z" fill="#000" stroke="#fff" stroke-width="1.5" stroke-linejoin="round"/></svg>';
const wall = () => performance.timeOrigin + performance.now();
const text = (v: unknown) => new TextEncoder().encode(JSON.stringify(v));
const frame = (type: number, v: unknown) => { const b = text(v), out = new Uint8Array(5 + b.length); out[0] = type; out.set(b, 5); return out.buffer; };

async function read(url: string): Promise<Data> {
  const buf = await (await fetch(url)).arrayBuffer(), n = new DataView(buf).getUint32(0, true);
  const h = JSON.parse(new TextDecoder().decode(new Uint8Array(buf, 4, n)));
  let o = 4 + n;
  return { ...h, frames: h.frames.map(([at, len]: [number, number]) => ({ at, data: buf.slice(o, (o += len)) })) };
}

/** A server that is a recording: the frames of `d` on the clock that starts at `start()`. */
class Replay {
  readyState = 0; binaryType = "arraybuffer";
  onopen: (() => void) | null = null; onmessage: ((m: { data: ArrayBuffer }) => void) | null = null; onclose: (() => void) | null = null; onerror = null;
  send(_b: Uint8Array) {}
  close() { this.readyState = 3; }
}

export function mountDuo(root: HTMLElement) {
  const section = root.closest("section")!, base = root.dataset.base!;
  const win = (s: string) => root.querySelector<HTMLElement>(`[data-side=${s}]`)!;
  const src = win("src"), copy = win("copy"), stages = [src, copy].map((w) => w.querySelector<HTMLElement>(".bw-stage")!);
  const ms = section.querySelector<HTMLElement>("[data-duo-ms]")!, zoomB = section.querySelector<HTMLButtonElement>("[data-duo-zoom]")!;
  const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;
  let data: Promise<Data> | null = null, script: Promise<void> | null = null, run = 0, seen = false, stop = () => {};
  let zoom = 1, goal = 1, look = { x: 512, y: 320 }, eye = { x: 512, y: 320 };

  const load = () => {
    data ??= read(`${base}rec/stream-session.bin`);
    return (script ??= new Promise((ok, no) => {
      const s = document.createElement("script");
      s.src = `${base}assets/player-live.min.js`;
      s.onload = () => ok(); s.onerror = no;
      document.head.append(s);
    }));
  };
  // Both windows show the same part of the page, at the same size.
  function frameUp() {
    const w = stages[0].parentElement!.clientWidth, k = (w / 1024) * zoom, W = w, H = w * 0.625;
    const x = Math.min(0, Math.max(W - 1024 * k, W / 2 - eye.x * k)), y = Math.min(0, Math.max(H - 640 * k, H / 2 - eye.y * k));
    for (const s of stages) { s.style.setProperty("--k", String(k)); s.style.setProperty("--x", `${x}px`); s.style.setProperty("--y", `${y}px`); s.style.setProperty("--c", String(Math.min(1.5, (0.95 / k) * Math.sqrt(zoom)))); }
  }
  const cursor = (stage: HTMLElement) => { const c = document.createElement("div"); c.className = "bw-cur"; c.innerHTML = ARROW; c.hidden = true; stage.append(c); return { at: (x: number, y: number, k: string) => { c.hidden = false; c.style.transform = `translate(${x}px, ${y}px)`; if (k !== "m") c.classList.toggle("down", k === "d"); } }; };

  async function play() {
    stop();
    const me = ++run;
    await load();
    const d = await data!;
    if (me !== run) return;
    const zero = d.log[0][0] - 600, last = Math.max(d.log[d.log.length - 1][0], d.frames[d.frames.length - 1].at) - zero;
    for (const s of stages) s.replaceChildren();
    const app = document.createElement("iframe");
    app.title = "The Slackwater app"; app.tabIndex = -1; app.src = root.dataset.app!;
    const mount = document.createElement("div");
    stages[0].append(app); stages[1].append(mount);
    const curA = cursor(stages[0]), curB = cursor(stages[1]);
    await new Promise<void>((ok) => { const f = () => ((app.contentWindow as App)?.slackwater && app.contentDocument?.querySelector(".ship") ? ok() : void setTimeout(f, 40)); f(); });
    if (me !== run) return;

    // The recorded server. Its clock is this page's: moment `zero` of the session is `t` below.
    let t = Infinity, sock: Replay | null = null, next = 0;
    const deliver = (b: ArrayBuffer) => {
      const u = new Uint8Array(b);
      sock?.onmessage?.({ data: b });
      if (u[0] === 3) pointer(b);
    };
    // the copy's pointer is the one in the stream
    async function pointer(b: ArrayBuffer) {
      const body = b.slice(5), u = new Uint8Array(body, 0, 2);
      const s = u[0] === 0x1f && u[1] === 0x8b ? await new Response(new Blob([body]).stream().pipeThrough(new DecompressionStream("gzip"))).text() : new TextDecoder().decode(body);
      for (const [, c, p] of JSON.parse(s)) if (c === "ptr" && p.x != null) curB.at(p.x, p.y, p.k);
    }
    const key = `replay:${me}`, start = wall() + 1e7; // held until both sides are ready
    const Native = window.WebSocket;
    class Sock extends Replay {
      constructor() {
        super();
        sock = this;
        setTimeout(() => {
          this.readyState = 1; this.onopen?.();
          this.onmessage?.({ data: frame(1, { ...d.hello, serverTime: wall(), t0: start }) });
          for (; next < d.frames.length && d.frames[next].at < zero; next++) deliver(d.frames[next].data);
        }, NET);
      }
      send(b: Uint8Array) { // clock probes cross the same simulated network, both ways
        if (b[0] !== 5) return;
        const { clientTime } = JSON.parse(new TextDecoder().decode(b.subarray(5)));
        // Server and viewer are on one clock here, so the answer says "no offset" however late a
        // busy page runs these timers.
        setTimeout(() => this.onmessage?.({ data: frame(6, { serverTime: (clientTime + wall()) / 2, clientTime }) }), 2 * NET);
      }
    }
    window.WebSocket = function (url: string, p?: string | string[]) { return url === key ? new Sock() : new Native(url, p); } as unknown as typeof WebSocket;
    Object.assign(window.WebSocket, { prototype: Native.prototype });
    const api = (window as unknown as { domcast: { createLivePlayer(el: HTMLElement, o: object): Promise<LivePlayer> } }).domcast;
    const player = await api.createLivePlayer(mount, { src: key, cache: false, captureInput: false, fit: "none", copyMode: true });
    window.WebSocket = Native;
    let raf = 0;
    stop = () => { cancelAnimationFrame(raf); player.destroy(); stop = () => {}; };
    if (me !== run) return stop();
    const step = (app.contentWindow as App).slackwater!.play(d.log, zero, (x, y, k) => { curA.at(x, y, k); look = { x, y }; });

    // `t0` is the engine's time 0 on the server's clock: move it to where this playing started.
    t = wall() + 250;
    sock!.onmessage?.({ data: frame(5, { t0: t + (d.t0 - zero), serverTime: wall() }) });
    let shown = 0, over = 0;
    const tick = () => {
      const now = wall() - t;
      if (now >= 0) step(now);
      for (; next < d.frames.length && d.frames[next].at - zero + NET <= now; next++) deliver(d.frames[next].data);
      zoom += (goal - zoom) * 0.12; if (Math.abs(goal - zoom) < 0.002) zoom = goal;
      eye.x += (look.x - eye.x) * 0.06; eye.y += (look.y - eye.y) * 0.06;
      frameUp();
      if (now - shown > 400) {
        shown = now;
        // Only what arrived since the start: the page before it came all at once, its times still
        // on the clock of `start` above (`arrived` is this page's clock, so is `t`).
        const f = player.trace().frames.filter((x) => x.arrived >= t).slice(-12).map((x) => x.applied - x.emit).sort((a, b) => a - b);
        if (f.length && now > 700) ms.textContent = `${Math.round(f[f.length >> 1])} ms`;
      }
      if (now > last + NET + 1800) { over ||= 1; if (seen) return void play(); }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
  }

  section.querySelector("[data-duo-swap]")!.addEventListener("click", () => {
    // `order`, not a move in the document: moving an iframe reloads it
    const was = [src, copy].map((w) => w.getBoundingClientRect());
    root.classList.toggle("swapped");
    const on = root.classList.contains("swapped");
    src.style.order = on ? "2" : ""; copy.style.order = on ? "1" : "";
    [src, copy].forEach((w, i) => { const r = w.getBoundingClientRect(); if (!reduce) w.animate([{ transform: `translate(${was[i].left - r.left}px, ${was[i].top - r.top}px)`, zIndex: i ? 1 : 2 }, { transform: "none", zIndex: i ? 1 : 2 }], { duration: 520, easing: "cubic-bezier(.3,.7,.2,1)" }); });
  });
  zoomB.addEventListener("click", () => { goal = goal === 1 ? 2.2 : 1; zoomB.setAttribute("aria-pressed", String(goal > 1)); zoomB.textContent = goal > 1 ? "Zoom out" : "Zoom in"; });
  section.querySelector("[data-duo-again]")!.addEventListener("click", () => void play());
  new ResizeObserver(frameUp).observe(root);
  frameUp();
  new IntersectionObserver((e, o) => { if (e[0].isIntersecting) { o.disconnect(); void load(); } }, { rootMargin: "800px" }).observe(root);
  new IntersectionObserver((e) => {
    const was = seen;
    seen = e[0].isIntersecting;
    if (seen && !was) void play();
    if (!seen && was) { run++; stop(); } // nothing runs off screen
  }, { threshold: 0.25 }).observe(root);
}
