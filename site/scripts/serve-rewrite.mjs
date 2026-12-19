// Mimics production: utkarshkanwat.com rewrites /domcast/* to this build; every other path
// belongs to the main site. Here those other paths return 404 "main site" and are logged,
// so a test can prove the domcast pages never request anything outside /domcast/.
//
//   node scripts/serve-rewrite.mjs [port]      (serves dist/, default port 4321)
import { createServer } from "node:http";
import { readFile, stat } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), "..", "dist");
const port = Number(process.argv[2] || 4321);
const types = {
  ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css",
  ".json": "application/json", ".svg": "image/svg+xml", ".woff2": "font/woff2", ".woff": "font/woff",
  ".png": "image/png", ".xml": "application/xml", ".txt": "text/plain", ".dcast": "application/octet-stream",
  ".wasm": "application/wasm", ".pf_meta": "application/octet-stream", ".pf_index": "application/octet-stream",
  ".pf_fragment": "application/octet-stream",
};

createServer(async (req, res) => {
  const url = new URL(req.url, "http://x");
  if (url.pathname === "/domcast") {
    res.writeHead(308, { location: "/domcast/" + url.search });
    return res.end();
  }
  if (!url.pathname.startsWith("/domcast/")) {
    console.log(`MAIN-SITE ${req.method} ${url.pathname}`);
    res.writeHead(404, { "content-type": "text/plain" });
    return res.end("main site");
  }
  let file = path.join(root, decodeURIComponent(url.pathname));
  if (!file.startsWith(root)) { res.writeHead(400); return res.end(); }
  try {
    if ((await stat(file)).isDirectory()) file = path.join(file, "index.html");
    const body = await readFile(file);
    res.writeHead(200, { "content-type": types[path.extname(file)] || "application/octet-stream", "content-length": body.length });
    res.end(req.method === "HEAD" ? undefined : body);
  } catch {
    console.log(`404 ${url.pathname}`);
    res.writeHead(404, { "content-type": "text/plain" });
    res.end("not found");
  }
}).listen(port, "127.0.0.1", () => console.log(`serving dist/ as utkarshkanwat.com/domcast/ on http://127.0.0.1:${port}/domcast/`));
