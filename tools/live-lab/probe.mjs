// Lab remote probe (runs on the sandbox next to `domcast live`): the DOM checkpoint of the page
// domcast drives. Attaches its own CDP session to the domcast Chrome page (never domcast's) and
// answers over HTTP (bind 0.0.0.0):
//   /time  the sandbox wall clock (for the Mac's clock offset)
//   /lab   the page's window.__lab() state and its handler log (window.__labLog, wall ms)
// usage: node probe.mjs [port=9100]
import http from "node:http";
import { readdirSync, readFileSync } from "node:fs";
const port = +(process.argv[2] || 9100);
let conn = null;
const find = async () => {
  for (const d of readdirSync("/tmp").filter((d) => d.startsWith("domcast-chrome-"))) {
    let p = 0;
    try { p = +readFileSync(`/tmp/${d}/DevToolsActivePort`, "utf8").split("\n")[0]; } catch {}
    if (!p) continue;
    try {
      const list = await (await fetch(`http://127.0.0.1:${p}/json/list`)).json();
      const t = list.find((t) => t.type === "page" && !t.url.startsWith("devtools"));
      if (t) return t;
    } catch {}
  }
  return null;
};
const connect = async () => {
  const t = await find();
  if (!t) return null;
  const ws = new WebSocket(t.webSocketDebuggerUrl);
  await new Promise((r, j) => { ws.addEventListener("open", r); ws.addEventListener("error", j); });
  let id = 0;
  const pending = new Map();
  const c = { alive: true };
  ws.addEventListener("message", (m) => { const d = JSON.parse(m.data); if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); } });
  ws.addEventListener("close", () => { c.alive = false; });
  // A command in flight across a renderer swap may never be answered: give up after 3 s.
  c.call = (method, params = {}) => new Promise((r) => { const i = ++id; pending.set(i, r); ws.send(JSON.stringify({ id: i, method, params })); setTimeout(() => { if (pending.has(i)) { pending.delete(i); r({ timeout: true }); } }, 3000); });
  return c;
};
const ev = async (expr) => {
  if (!conn || !conn.alive) { try { conn = await connect(); } catch { conn = null; } }
  if (!conn) return null;
  const r = await conn.call("Runtime.evaluate", { expression: expr, returnByValue: true });
  return r.result?.result?.value ?? null;
};
http.createServer(async (req, res) => {
  const u = new URL(req.url, "http://x");
  const j = (o) => { res.writeHead(200, { "content-type": "application/json", "access-control-allow-origin": "*", "cache-control": "no-store" }); res.end(JSON.stringify(o)); };
  if (u.pathname === "/time") return j({ t: Date.now() });
  if (u.pathname === "/lab") {
    const since = +(u.searchParams.get("since") || 0);
    const v = await ev(`JSON.stringify({ t: Date.now(), url: location.href, lab: window.__lab ? __lab() : null, log: (window.__labLog || []).filter((e) => e.t > ${since}) })`);
    return j(v ? JSON.parse(v) : { t: Date.now(), lab: null, log: [] });
  }
  res.writeHead(404);
  res.end();
}).listen(port, "0.0.0.0", () => console.log("lab probe", port));
