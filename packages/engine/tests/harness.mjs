// Shared by the engine, Playwright and extension tests: a fixture server, Chrome, and a
// `domcast rec` (CLI) recording of the same page for parity checks.
import { execFile, spawn } from "node:child_process";
import { promisify } from "node:util";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import { dirname, extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
export const FIXTURES = join(here, "fixtures");
const repo = resolve(here, "../../..");

export const CHROME =
  process.env.CHROME_PATH ||
  ["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"].find(
    (p) => existsSync(p),
  );

const TYPES = { ".html": "text/html", ".css": "text/css", ".svg": "image/svg+xml", ".js": "text/javascript" };

/** Serves `dir` on an ephemeral port (all interfaces: `localhost` and `127.0.0.1` are two sites). */
export function serve(dir = FIXTURES) {
  return new Promise((done) => {
    const server = http.createServer((req, res) => {
      const file = join(dir, new URL(req.url, "http://x").pathname);
      if (!file.startsWith(dir) || !existsSync(file)) {
        res.writeHead(404).end();
        return;
      }
      res.writeHead(200, { "content-type": TYPES[extname(file)] ?? "application/octet-stream", "cache-control": "no-store" });
      res.end(readFileSync(file));
    });
    server.listen(0, () => done({ server, port: server.address().port, close: () => server.close() }));
  });
}

/** The `domcast` CLI binary (DOMCAST_BIN, else target/{release,debug}/domcast), or null. */
export function cliBinary() {
  const found = [process.env.DOMCAST_BIN, join(repo, "target/release/domcast"), join(repo, "target/debug/domcast")].find(
    (p) => p && existsSync(p),
  );
  return found ?? null;
}

/**
 * Records `url` with `domcast rec` for `ms` and returns the `.dcast` bytes and its JSON
 * (async: the fixture server runs in this process).
 */
export async function cliRecord(url, ms, { viewport = "1280x800" } = {}) {
  const out = join(mkdtempSync(join(tmpdir(), "dcast-cli-")), "cli.dcast");
  const { stdout } = await promisify(execFile)(
    cliBinary(),
    ["rec", url, "-o", out, "--duration", `${ms}ms`, "--viewport", viewport, "--json", "-q"],
    { env: { ...process.env, CHROME_NO_SANDBOX: "1" }, encoding: "utf8", timeout: ms + 60_000 },
  );
  return { bytes: readFileSync(out), json: JSON.parse(stdout) };
}

/** Human-readable difference of two metrics (empty when identical). */
export function metricsDiff(a, b) {
  const out = [];
  if (a.elements !== b.elements) out.push(`elements ${a.elements} vs ${b.elements}`);
  if (a.words !== b.words) out.push(`words ${a.words} vs ${b.words}`);
  if (a.wordsDigest !== b.wordsDigest) out.push("word multiset differs");
  for (const tag of new Set([...Object.keys(a.tags), ...Object.keys(b.tags)])) {
    if ((a.tags[tag] ?? 0) !== (b.tags[tag] ?? 0)) out.push(`<${tag}> ${a.tags[tag] ?? 0} vs ${b.tags[tag] ?? 0}`);
  }
  return out.join("; ");
}

export function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}


/**
 * Headless Chrome driven over `--remote-debugging-pipe` (raw CDP, flat sessions). The pipe also
 * allows `Extensions.loadUnpacked`, which is how tests load an unpacked extension: branded
 * Chrome ignores `--load-extension` since v137.
 */
export function launchChromePipe({ args: extraArgs = [], downloadDir } = {}) {
  const profile = mkdtempSync(join(tmpdir(), "dcast-chrome-"));
  if (downloadDir) {
    // Where chrome.downloads saves (honouring its filenames), without a prompt.
    mkdirSync(join(profile, "Default"), { recursive: true });
    writeFileSync(
      join(profile, "Default", "Preferences"),
      JSON.stringify({ download: { default_directory: downloadDir, prompt_for_download: false } }),
    );
  }
  const proc = spawn(
    CHROME,
    [
      "--headless=new", "--no-sandbox", "--mute-audio", "--remote-debugging-pipe", "--enable-unsafe-extension-debugging",
      `--user-data-dir=${profile}`, "--no-first-run", "--no-default-browser-check", "--window-size=1280,800",
      ...extraArgs, "about:blank",
    ],
    { stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] },
  );
  const [, , , toChrome, fromChrome] = proc.stdio;
  let buf = "";
  let nextId = 0;
  const pending = new Map();
  const listeners = new Set();
  fromChrome.on("data", (chunk) => {
    buf += chunk.toString();
    for (let i; (i = buf.indexOf("\0")) >= 0; ) {
      const msg = JSON.parse(buf.slice(0, i));
      buf = buf.slice(i + 1);
      if (msg.id === undefined) {
        for (const l of listeners) l(msg);
        continue;
      }
      const p = pending.get(msg.id);
      if (!p) continue;
      pending.delete(msg.id);
      if (msg.error) p.reject(Object.assign(new Error(`${p.method}: ${msg.error.message}`), msg.error));
      else p.resolve(msg.result);
    }
  });
  let closed = false;
  const gone = (method) => Object.assign(new Error(`${method}: Chrome is closed`), { disconnected: true });
  const send = (method, params = {}, sessionId) => {
    const answer = new Promise((resolve, reject) => {
      if (closed) return reject(gone(method));
      const id = ++nextId;
      pending.set(id, { resolve, reject, method });
      toChrome.write(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) }) + "\0");
    });
    answer.catch(() => {}); // (one nobody waits for any more may still fail when Chrome closes)
    return answer;
  };
  /** Evaluates `expression` (awaiting promises) in a flat session; returns the value or throws. */
  const evaluate = async (sessionId, expression) => {
    const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true }, sessionId);
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
    return r.result.value;
  };
  return {
    send,
    evaluate,
    on: (l) => (listeners.add(l), () => listeners.delete(l)),
    /** Kills Chrome; every command still waiting, or sent later, fails: nothing waits on it. */
    close() {
      closed = true;
      for (const p of pending.values()) p.reject(gone(p.method));
      pending.clear();
      proc.kill("SIGKILL");
      setTimeout(() => rmSync(profile, { recursive: true, force: true }), 500);
    },
  };
}
