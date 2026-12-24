// Fails the build if anything in dist/ could reach outside /domcast/ on utkarshkanwat.com.
// The site is mounted into his main site by a rewrite (/domcast/* -> this build), so every
// page, asset, font, script and search index must be addressed under /domcast/.
//
// Checks every built .html/.css/.js/.mjs/.json/.xml/.txt/.webmanifest file for:
//   - root-absolute paths ("/x" or url(/x)) not under /domcast/
//   - absolute URLs other than the allowed ones
//   - service workers, cookies, and browser-storage keys without a `domcast:` prefix
// and that dist/ holds nothing outside dist/domcast/.
import { readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const dist = path.join(here, "dist");
const BASE = "/domcast/";
const ALLOWED_URLS = [
  "https://utkarshkanwat.com/", // his main site, and canonical URLs under /domcast/
  "https://github.com/ukanwat/domcast",
  "https://ukanwat.github.io/domcast/", // this same site's Pages origin (recordings fetched from it on the main domain)
];
// Outbound citations on the landing page (plain <a href> links a reader follows; never fetched).
const CITATIONS = [
  "https://github.com/rrweb-io/rrweb/blob/master/guide.md",
  "https://playwright.dev/docs/trace-viewer",
];
// Photo credits in the landing footer (links to each wallpaper's page on Unsplash; never fetched,
// the images themselves are self-hosted under /domcast/assets/wall/).
const CREDIT_PREFIX = "https://unsplash.com/photos/";
// Strings that look like URLs but are never requested by the page.
const IGNORED_URLS = [
  "http://www.w3.org/", // XML / SVG namespaces
  "https://www.w3.org/",
  "http://127.0.0.1:8731/", "http://127.0.0.1:8732/", // the recorded pages' URLs, shown as text in inspect output
  "https://news.ycombinator.com", "https://text.npr.org", "https://danluu.com", // shown as text
  "https://p", "https://example.com", // dummy bases for new URL() parsing inside Pagefind (never fetched)
  "https://${", // the live player's address bar: `https://` + what the person typed
  "https://...", // placeholder text in the format docs (escaped HTML in a code span)
];
// Library defaults that are always overridden by configuration (checked at runtime too,
// by the proxy test): Pagefind UI's built-in bundle path, which Starlight replaces with
// /domcast/pagefind/.
const KNOWN_DEFAULTS = [
  [/ui-core\.[\w-]+\.js$/, "/pagefind/"],
  [/pagefind[\\/][\w-]+\.js$/, "/pagefind/"], // Pagefind's own default; the UI passes bundlePath
  [/pagefind[\\/][\w-]+\.js$/, "/g,"], // a regex literal (/"/g), not a path
];
const TEXT = /\.(html|css|js|mjs|json|xml|txt|webmanifest|svg)$/;

const files = [];
(function walk(dir) {
  for (const name of readdirSync(dir)) {
    const p = path.join(dir, name);
    if (statSync(p).isDirectory()) walk(p);
    else files.push(p);
  }
})(dist);

const problems = [];
const rel = (p) => path.relative(dist, p);
for (const f of files) {
  if (!rel(f).startsWith("domcast" + path.sep)) problems.push(`${rel(f)}: file outside dist/domcast/`);
}

for (const f of files.filter((f) => TEXT.test(f))) {
  // Pagefind's index fragments are compressed binary data with a .json-ish name; skip non-UTF8.
  const text = readFileSync(f, "utf8");
  if (text.includes("�")) continue;
  const at = (i) => `${rel(f)}:${text.slice(0, i).split("\n").length}`;

  const refs = []; // [index, value]
  if (/\.(html|svg|xml)$/.test(f)) {
    // Attribute values that browsers request or navigate to.
    for (const m of text.matchAll(/\s(href|src|action|srcset|poster|content|data|xlink:href)\s*=\s*("[^"]*"|'[^']*')/g)) {
      const v = m[2].slice(1, -1);
      for (const part of m[1] === "srcset" ? v.split(",").map((x) => x.trim().split(/\s+/)[0]) : [v]) refs.push([m.index, part]);
    }
    for (const m of text.matchAll(/<loc>([^<]*)<\/loc>/g)) refs.push([m.index, m[1]]);
  }
  if (/\.(html|css)$/.test(f)) {
    for (const m of text.matchAll(/url\(\s*["']?([^"')\s]+)/g)) if (!m[1].startsWith("data:")) refs.push([m.index, m[1]]);
    for (const m of text.matchAll(/@import\s+["']([^"']+)/g)) refs.push([m.index, m[1]]);
  }
  if (/\.(js|mjs|html|json)$/.test(f)) {
    // Standalone string literals that are a path or a URL ("/x/…", "https://…").
    // A literal right after `+` is a suffix joined to the base path at runtime, e.g.
    // Starlight's `"/domcast/".replace(…) + "/pagefind/"`, so it isn't a root path by itself.
    for (const m of text.matchAll(/(\+\s*)?(["'`])((?:\/[A-Za-z_][^"'`\s<>]*)|(?:https?:\/\/[^"'`\s<>]+))\2/g)) {
      if (m[1]) continue;
      refs.push([m.index, m[3]]);
    }
  }

  // rec/ holds recordings and the CLI's output about them (inspect, diff, a frozen page). URLs
  // inside are data about the recorded sites and are never requested: players and frozen pages
  // run them under CSP default-src 'none'. Storage and service-worker rules still apply below.
  const isRecData = rel(f).startsWith(path.join("domcast", "rec") + path.sep);
  for (const [i, v] of isRecData ? [] : refs) {
    if (v.startsWith("#") || v.startsWith("data:") || v.startsWith("mailto:") || /^[a-z]+:$/.test(v)) continue;
    if (/^https?:\/\//.test(v) || v.startsWith("//")) {
      const u = v.startsWith("//") ? "https:" + v : v;
      if (ALLOWED_URLS.some((a) => u.startsWith(a))) continue;
      if (IGNORED_URLS.some((a) => u.startsWith(a))) continue;
      if (CITATIONS.includes(u) || u.startsWith(CREDIT_PREFIX)) continue;
      problems.push(`${at(i)}: external URL ${u}`);
    } else if (v.startsWith("/")) {
      if (v.startsWith(BASE) || v === "/domcast") continue;
      if (v === "/" && /\.html$/.test(f)) continue; // a plain link back to his main site
      if (KNOWN_DEFAULTS.some(([file, value]) => file.test(f) && value === v)) continue;
      problems.push(`${at(i)}: root-absolute path ${JSON.stringify(v)}`);
    }
  }

  if (/serviceWorker\s*\.\s*register/.test(text)) problems.push(`${rel(f)}: registers a service worker`);
  if (/document\.cookie\s*=/.test(text)) problems.push(`${rel(f)}: sets a cookie`);
  for (const m of text.matchAll(/(?:localStorage|sessionStorage)\.(?:getItem|setItem|removeItem)\(\s*["'`]([^"'`]*)/g)) {
    if (!m[1].startsWith("domcast:")) problems.push(`${at(m.index)}: storage key ${JSON.stringify(m[1])} without domcast: prefix`);
  }
  // The live player's asset cache; the page turns it off (scripts/live.ts: `cache: false`).
  if (!/player-live\.min\.js$/.test(f) && /indexedDB\.open\(\s*["'`](?!domcast:)/.test(text)) problems.push(`${rel(f)}: IndexedDB name without domcast: prefix`);
}

const counts = files.reduce((acc, f) => ((acc[path.extname(f)] = (acc[path.extname(f)] || 0) + 1), acc), {});
console.log(`check-isolation: ${files.length} files`, counts);
if (problems.length) {
  console.error(`\n${problems.length} isolation problem(s):\n  ` + [...new Set(problems)].slice(0, 80).join("\n  "));
  process.exit(1);
}
console.log("check-isolation: ok, everything is under /domcast/");
