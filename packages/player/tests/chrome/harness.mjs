// Shared real-Chrome harness: serves a page running dist/player.min.js over local HTTP (so blob
// and canvas reads are same-origin), records every other request the page makes, and returns the
// JSON the page script puts in document.title. PLAYER=path runs another build (e.g. the old one).
// Env: CHROME=path, CHROME_NO_SANDBOX=1 inside sandboxes.
import { spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { gzipSync } from "node:zlib";

const here = path.dirname(new URL(import.meta.url).pathname);
const PLAYER = process.env.PLAYER || path.join(here, "../../dist/player.min.js");
const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";

/** A `.dcast` v1 file: `assets` maps hash -> {bytes, mime}. */
export function dcast(doc, assets = {}) {
  const table = {};
  const parts = [];
  let off = 0;
  for (const [h, a] of Object.entries(assets)) {
    table[h] = { off, len: a.bytes.length, mime: a.mime };
    parts.push(a.bytes);
    off += a.bytes.length;
  }
  const gz = gzipSync(Buffer.from(JSON.stringify({ ...doc, assets: table })));
  const head = Buffer.alloc(16);
  head.write("DCAST\x01\x00\x00", "latin1");
  head.writeUInt32LE(gz.length, 8);
  return Buffer.concat([head, gz, ...parts]);
}

export function makeDoc(frame, events = [], durationMs = 3000) {
  const vp = frame.vp || { w: 800, h: 500, dpr: 1 };
  return {
    v: 1,
    meta: { createdAt: "2026-12-21T00:00:00Z", generator: "t", title: "t", url: "https://e.test/", viewport: vp, colorScheme: "light", durationMs, pages: [{ t: 0, url: "https://e.test/", title: "T", epoch: 0 }] },
    events: [[0, "kf", { epoch: 0, frame: { url: "https://e.test/", title: "T", vp, scroll: [0, 0], sheets: [], ...frame } }], ...events],
  };
}

/**
 * Runs `body` (the source of an async function body with `p` = player, `f` = the current replay
 * iframe, `d` = its document, `w` = its window (looked up at each use), `r` = result object) and returns `{result, requests}`.
 * No virtual time (it doesn't wait for off-thread image decodes): the page holds its load event
 * on /hold until it has posted its result to /done, and Chrome dumps/screenshots after load.
 * `png` also writes a screenshot of the page after the script finished.
 * `pre` runs before the player is created (e.g. a watcher of every frame from the start).
 */
export async function run({ file, body, png, size = [800, 500], pre = "" }) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "dc-chrome-"));
  const page = `<!doctype html><style>body{margin:0}</style><div id=m style="width:${size[0]}px;height:${size[1]}px"></div>
<script>${fs.readFileSync(PLAYER, "utf8").replace(/<\/script/g, "<\\/script")}</script><script>${pre}
(async()=>{const r={};try{const b=new Uint8Array(await (await fetch("/file.dcast")).arrayBuffer());
const p=await window.domcast.createPlayer(document.getElementById("m"),{src:b});
// f/d/w: the current replay iframe, its document and window (a rebuild from a keyframe is a new
// document in a new iframe, shown when its gate opens).
const cur=()=>[...document.querySelectorAll("#m iframe")].pop();Object.defineProperties(window,{f:{get:cur,configurable:true},d:{get:()=>cur().contentDocument,configurable:true},w:{get:()=>cur().contentWindow,configurable:true}});
${body}
}catch(e){r.error=String(e&&e.message||e);}await fetch("/done",{method:"POST",body:JSON.stringify(r)});})();
</script><img src="/hold" style="display:none">`;
  const requests = [];
  let result;
  let hold = [];
  const server = http.createServer((req, res) => {
    if (req.url === "/page.html") return res.writeHead(200, { "content-type": "text/html" }).end(page);
    if (req.url === "/file.dcast") return res.writeHead(200).end(file);
    if (req.url === "/hold") return result ? res.end() : hold.push(res);
    // Pixels (canvas `can`, tiles) are shown by media.min.js, loaded next to the player.
    if (req.url === "/media.min.js") return res.writeHead(200, { "content-type": "text/javascript" }).end(fs.readFileSync(path.join(path.dirname(PLAYER), "media.min.js")));
    if (req.url === "/done") {
      let b = "";
      req.on("data", (c) => (b += c));
      req.on("end", () => {
        result = JSON.parse(b);
        res.end();
        for (const h of hold) h.end();
        hold = [];
      });
      return;
    }
    requests.push(req.url);
    res.writeHead(200, { "content-type": "text/html" }).end("<title>LIVE SITE</title>live");
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const url = `http://127.0.0.1:${server.address().port}/page.html`;
  // Resolves to Chrome's exit code and the end of its stderr (why it gave no result, if so).
  const chrome = (extra) =>
    new Promise((resolve, reject) => {
      const args = ["--headless=new", "--mute-audio", "--disable-gpu", "--no-first-run", "--hide-scrollbars", `--user-data-dir=${tmp}/prof`, "--timeout=60000", `--window-size=${size[0]},${size[1]}`, ...extra, url];
      if (process.env.CHROME_NO_SANDBOX) args.unshift("--no-sandbox");
      const cp = spawn(CHROME, args, { stdio: ["ignore", "ignore", "pipe"] });
      let err = "";
      cp.stderr.on("data", (d) => (err = (err + d).slice(-4000)));
      cp.on("error", reject);
      cp.on("close", (code, signal) => resolve({ code, signal, err }));
    });
  try {
    const ran = await chrome(["--dump-dom"]);
    if (!result) {
      const why = ran.code !== 0 || ran.signal ? `Chrome exited with ${ran.signal || `code ${ran.code}`}` : "Chrome exited normally";
      throw new Error(`page posted no result (${why}${process.env.CHROME_NO_SANDBOX ? "" : "; inside a sandbox set CHROME_NO_SANDBOX=1"}). Chrome stderr:\n${ran.err.trim().split("\n").slice(-15).join("\n")}`);
    }
    const first = result;
    if (png) {
      result = undefined;
      await chrome([`--screenshot=${png}`]);
    }
    return { result: first, requests };
  } finally {
    server.close();
  }
}

/** Compares `got` with `want` key by key; prints and exits non-zero on any difference. */
export function expect(name, got, want) {
  let ok = true;
  for (const k of Object.keys(want)) {
    if (JSON.stringify(got[k]) !== JSON.stringify(want[k])) {
      ok = false;
      console.error(`FAIL ${name} ${k}: got ${JSON.stringify(got[k])} want ${JSON.stringify(want[k])}`);
    }
  }
  if (got.error && !("error" in want)) {
    ok = false;
    console.error(`FAIL ${name}: ${got.error}`);
  }
  console.log(ok ? `PASS ${name}` : `FAIL ${name}`);
  if (!ok) process.exitCode = 1;
  return ok;
}
