// Shared real-Chrome harness for the live viewer: a page running dist/player-live.min.js (and
// media.min.js next to it) fed by a stubbed stream server, over local HTTP. `page` is the source
// of an async function in the page; it uses `srv` (the server's side: `kf`, `events`, `media`,
// `asset`, `send`; `srv.got` holds the frames the viewer sent) and returns the result. `drive`
// (optional) runs in node next to it with `{call, ev}` (CDP). Returns `{result, errors}`: errors
// are the page's console.error lines and uncaught exceptions.
// Env: DIST=another build's directory, CHROME=path, CHROME_NO_SANDBOX=1 inside sandboxes.
import { spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";

const here = path.dirname(new URL(import.meta.url).pathname);
const DIST = process.env.DIST || path.join(here, "../../dist");
const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function server(control) {
  const text = (v) => new TextEncoder().encode(JSON.stringify(v));
  const frame = (type, seq, body) => {
    const out = new Uint8Array(5 + body.length);
    out[0] = type;
    new DataView(out.buffer).setUint32(1, seq, true);
    out.set(body, 5);
    return out.buffer;
  };
  let ws;
  let seq = 0;
  let opened;
  const srv = {
    open: new Promise((r) => (opened = r)),
    got: [],
    t0: Date.now(),
    onInput: () => {},
    now: () => Date.now() - srv.t0,
    send: (type, v, s = seq) => ws.onmessage({ data: frame(type, s, text(v)) }),
    kf: (epoch, tree, more = {}) => srv.send(2, [srv.now(), "kf", { epoch, frame: { url: `https://e.test/${epoch}`, title: "T", vp: { w: 600, h: 300, dpr: 1 }, colorScheme: "light", scroll: [0, 0], sheets: [], scrollbars: "hidden", tree, ...more } }], ++seq),
    events: (evs) => (srv.send(3, evs, ++seq), seq),
    media: (evs) => srv.send(11, evs),
    asset: (hash, mime, bytes, sub) => {
      const h = text({ hash, mime, sub, off: 0, total: bytes.length });
      const p = new Uint8Array(4 + h.length + bytes.length);
      new DataView(p.buffer).setUint32(0, h.length, true);
      p.set(h, 4);
      p.set(bytes, 4 + h.length);
      ws.onmessage({ data: frame(4, 0, p) });
    },
  };
  window.WebSocket = class {
    constructor() {
      ws = this;
      this.readyState = 0;
      setTimeout(() => {
        this.readyState = 1;
        this.onopen();
        srv.send(1, { v: 1, serverTime: Date.now(), seqHead: 0, t0: srv.t0, clientId: 1, canControl: control, meta: null });
        if (control) srv.send(0x22, { you: true, holder: 1 });
        opened();
      });
    }
    send(b) {
      const u = new Uint8Array(b);
      const v = u.length > 5 ? JSON.parse(new TextDecoder().decode(u.subarray(5))) : null;
      srv.got.push([performance.now(), u[0], v]);
      if (u[0] === 0x20) srv.onInput(v);
    }
    close() {}
  };
  /** The document on screen. */
  window.shown = () => [...document.querySelectorAll("#stage iframe")].find((f) => f.style.visibility !== "hidden").contentDocument;
  window.tree = (style, ...body) => [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, style ? [[4, "style", {}, [[5, "#t", style]]]] : []], [6, "body", {}, body]]]]];
  window.sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  window.until = async (f, ms = 5000) => {
    for (const end = performance.now() + ms; performance.now() < end; await sleep(10)) if (await f()) return true;
    return false;
  };
  return srv;
}

export async function runLive({ page, drive, control = false }) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "dc-live-"));
  const html = `<!doctype html><meta charset=utf-8><style>body{margin:0}</style><div id=stage style="width:600px;height:300px"></div>
<script>const srv = (${server})(${control});</script><script src="/player-live.min.js"></script>
<script>/** The player, joined; "first" sends the first state. */
const player = async (first) => { const p = window.domcast.createLivePlayer(document.getElementById("stage"), { src: "ws://stub", cache: false, fit: "none" }); await srv.open; first(); return p; };
(async () => { ${page} })().then((r) => (window.__r = { r })).catch((e) => (window.__r = { e: String(e.stack || e) }));</script>`;
  const web = http.createServer((q, r) => {
    if (q.url === "/") return r.writeHead(200, { "content-type": "text/html" }).end(html);
    const f = path.join(DIST, path.basename(q.url));
    if (q.url.endsWith(".js") && fs.existsSync(f)) return r.writeHead(200, { "content-type": "text/javascript" }).end(fs.readFileSync(f));
    r.writeHead(404).end();
  });
  await new Promise((r) => web.listen(0, "127.0.0.1", r));
  const args = ["--headless=new", "--mute-audio", "--incognito", "--no-first-run", "--autoplay-policy=no-user-gesture-required", "--disable-features=OptimizationGuideModelDownloading,OptimizationHintsFetching,OptimizationTargetPrediction,OptimizationHints", `--user-data-dir=${tmp}/prof`, "--window-size=600,300", "--remote-debugging-port=0", "about:blank"];
  if (process.env.CHROME_NO_SANDBOX) args.unshift("--no-sandbox");
  const proc = spawn(CHROME, args, { stdio: "ignore" });
  try {
    let port;
    for (let i = 0; i < 100 && !port; i++) {
      await sleep(100);
      try { port = fs.readFileSync(`${tmp}/prof/DevToolsActivePort`, "utf8").split("\n")[0]; } catch {}
    }
    const target = (await (await fetch(`http://127.0.0.1:${port}/json/list`)).json()).find((t) => t.type === "page");
    const ws = new WebSocket(target.webSocketDebuggerUrl);
    await new Promise((r) => ws.addEventListener("open", r));
    let id = 0;
    const pending = new Map();
    const errors = [];
    ws.addEventListener("message", (m) => {
      const d = JSON.parse(m.data);
      if (d.id) return pending.get(d.id)?.(d);
      if (d.method === "Runtime.consoleAPICalled" && d.params.type === "error") errors.push(d.params.args.map((a) => a.value ?? a.description).join(" "));
      if (d.method === "Runtime.exceptionThrown") errors.push(d.params.exceptionDetails.exception?.description ?? d.params.exceptionDetails.text);
    });
    const call = (method, params = {}) => new Promise((ok, no) => {
      pending.set(++id, (d) => (d.error ? no(new Error(`${method}: ${d.error.message}`)) : ok(d.result)));
      ws.send(JSON.stringify({ id, method, params }));
    });
    const ev = async (expression) => {
      const r = await call("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
      if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
      return r.result.value;
    };
    await call("Runtime.enable");
    await call("Page.enable");
    await call("Page.navigate", { url: `http://127.0.0.1:${web.address().port}/` });
    const driven = drive ? await drive({ call, ev }) : undefined;
    let r;
    for (let i = 0; i < 300 && !r; i++) {
      r = await ev("window.__r");
      if (!r) await sleep(100);
    }
    ws.close();
    if (!r || r.e) throw new Error(`live page: ${r ? r.e : "no result"}\n${errors.join("\n")}`);
    return { result: r.r, driven, errors };
  } finally {
    proc.kill();
    web.close();
    web.closeAllConnections();
  }
}

export function check(name, checks, info) {
  let ok = true;
  for (const [k, v] of Object.entries(checks)) {
    ok &&= !!v;
    console.log(`${v ? "ok  " : "FAIL"} ${name}: ${k}`);
  }
  if (info !== undefined && (!ok || process.env.VERBOSE)) console.log(JSON.stringify(info));
  if (!ok) process.exitCode = 1;
}
