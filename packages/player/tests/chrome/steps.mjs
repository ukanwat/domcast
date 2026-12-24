// Click-through (`<domcast-player steps>`, steps.min.js) driven like a visitor drives it: real mouse,
// touch and keyboard input, in Chrome and (when Playwright's are installed) Firefox and WebKit.
// The recording has a click in a scroller, in an iframe, in a shadow root, on an icon in a
// button, twice on one element, a double click, typing, a drag, a click right after a
// navigation, one whose page navigated before the click was read, and one on a node that isn't
// there. Every step must light the clicked element where it is on screen, wait before the click
// takes effect, and go on when it is clicked.
// CI=1 (or DOMCAST_ENGINES_REQUIRED=1): a missing engine or Playwright fails, never SKIPs.
import fs from "node:fs";
import http from "node:http";
import { createRequire } from "node:module";
import path from "node:path";
import { dcast, makeDoc } from "./harness.mjs";

const here = path.dirname(new URL(import.meta.url).pathname);
const dist = process.env.DIST || path.join(here, "../../dist");
const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const REQUIRED = !!(process.env.CI || process.env.DOMCAST_ENGINES_REQUIRED);
const missing = (what) => {
  console.log(`${REQUIRED ? "FAIL" : "SKIP"} steps: ${what}`);
  if (REQUIRED) process.exitCode = 1;
};
let pw;
try {
  pw = createRequire(path.join(here, "../../../playwright/package.json"))("playwright");
} catch {
  missing("playwright not installed");
  process.exit();
}

const css = `body{margin:0;font:16px sans-serif}button{position:absolute;margin:0;width:120px;height:40px}
#s{position:absolute;left:20px;top:80px;width:200px;height:100px;overflow:hidden}#s>div{height:600px;position:relative}
iframe{position:absolute;left:300px;top:80px;width:200px;height:100px;border:5px solid #999;padding:0}
#host{position:absolute;left:540px;top:80px}#log{position:absolute;left:20px;top:300px}#i{position:absolute;left:20px;top:400px;width:200px}`;
const inner = { url: "https://e.test/f", title: "", vp: { w: 200, h: 100, dpr: 1 }, scroll: [0, 0], sheets: [],
  tree: [102, "#doc", {}, [[103, "#d", "html"], [104, "html", {}, [[105, "head", {}, []], [106, "body", { style: "margin:0" }, [
    [107, "button", { id: "fb", style: "position:absolute;left:30px;top:20px;width:100px;height:30px" }, [[108, "#t", "In frame"]]]]]]]]] };
const page = (log, ...more) => [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[4, "style", {}, [[5, "#t", css]]]]], [6, "body", {}, [
  [10, "button", { id: "a", style: "left:20px;top:20px" }, [[11, "span", {}, [[12, "#t", "A"]]]]],
  [40, "p", { id: "log" }, [[41, "#t", log]]], ...more]]]]]];
const tree = page("start",
  [20, "div", { id: "s" }, [[21, "div", {}, [[22, "button", { id: "b", style: "left:10px;top:330px;width:400px" }, [[23, "#t", "B"]]]]]]],
  [100, "iframe", { id: "fr" }, [[101, "#f", inner]]],
  [30, "div", { id: "host" }, [[31, "#s", "open", {}, [[32, "button", { style: "width:90px;height:30px" }, [[33, "#t", "Shadow"]]]]]]],
  [42, "input", { id: "i" }, []]);
const ptr = (t, k, id, x, y, more) => [t, "ptr", { epoch: 0, k, x, y, id, tx: 0.5, ty: 0.5, ...more }];
const click = (t, id, x, y, log) => [ptr(t, "d", id, x, y), ptr(t + 60, "u", id, x, y), ptr(t + 65, "c", id, x, y), [t + 70, "mut", { epoch: 0, txt: [[41, log]] }]];
const vp = { w: 800, h: 500, dpr: 1 };
const events = [
  [100, "mark", { name: "m1", label: "Too early" }],
  [150, "mark", { name: "m2", label: "Press A" }],
  ...click(300, 11, 80, 40, "one"), // the span in the button
  [400, "scr", { epoch: 0, id: 20, x: 0, y: 300 }],
  ...click(600, 22, 60, 130, "two").map(([t, c, p]) => [t, c, c === "ptr" ? { ...p, tx: 0.075 } : p]), // scrolled, wider than its scroller
  ...click(900, 107, 380, 120, "three"),
  ...click(1200, 32, 585, 95, "four"),
  [1300, "inp", { epoch: 0, id: 42, val: "ty" }], [1400, "inp", { epoch: 0, id: 42, val: "typed" }],
  ...click(2000, 10, 80, 40, "five"),
  ...click(2700, 10, 80, 40, "six"), ...click(2850, 10, 80, 40, "six again"), // a double click
  ptr(3100, "d", 40, 30, 320), ptr(3120, "m", undefined, 90, 320), ptr(3200, "u", 40, 90, 320), // text selected: no step
  ...click(3500, 9999, 700, 400, "seven"), // not in the document
  ptr(3800, "d", 10, 80, 40), // its page went before the click was read
  [3830, "nav", { epoch: 1, url: "https://e.test/2", title: "2", kind: "load" }],
  [3830, "kf", { epoch: 1, frame: { url: "https://e.test/2", title: "2", vp, scroll: [0, 0], sheets: [], tree: page("page two") } }],
  ...click(3850, 10, 80, 40, "nine").map(([t, c, p]) => [t, c, { ...p, epoch: 1 }]),
].sort((a, b) => a[0] - b[0]);
const doc = { ...makeDoc({ tree, vp }, events, 4300), annotations: [
  { id: "a1", t: 670, kind: "callout", text: "Then B" }, // at the click's own printed time
] };
// What each step lights, in recorded px: the element's box, cut by its scroller.
const want = [
  { log: "start", box: [20, 20, 120, 40], text: "Press A" },
  { log: "one", box: [30, 110, 190, 40], text: "Then B" },
  { log: "two", box: [335, 105, 100, 30] },
  { log: "three", box: [540, 80, 90, 30] },
  { log: "four", box: [20, 20, 120, 40], input: "typed" },
  { log: "five", box: [20, 20, 120, 40] },
  { log: "six again", box: [680, 380, 40, 40] },
  { log: "seven", box: [20, 20, 120, 40] },
  { log: "page two", box: [20, 20, 120, 40] },
];
const N = want.length;

const files = { "/f.dcast": dcast(doc), "/none.dcast": dcast(makeDoc({ tree: page("x"), vp }, [[200, "mut", { epoch: 0, txt: [[41, "y"]] }]], 400)) };
const html = (src, attrs) => `<!doctype html><link rel=icon href="data:,"><meta name=viewport content="width=device-width"><style>body{margin:0}domcast-player{width:640px;height:445px}</style>
<script>window.ev=[];window.err=[];for(const n of ["step","finish","error"])addEventListener(n,(e)=>{if(e.target.localName==="domcast-player")ev.push([n,n==="error"?String(e.detail):e.detail])},true)</script>
<script src="player.min.js"></script><domcast-player src="${src}" ${attrs}></domcast-player><button id=after>after</button>`;
const server = http.createServer((q, r) => {
  const u = new URL(q.url, "http://x");
  if (u.pathname.endsWith("/")) return r.writeHead(200, { "content-type": "text/html" }).end(html(u.searchParams.get("f") || "/f.dcast", u.searchParams.get("a") ?? "steps"));
  if (files[u.pathname]) return r.end(files[u.pathname]);
  const f = path.join(dist, path.basename(u.pathname));
  // /alone/ is a site that copied only player.min.js.
  const there = u.pathname.endsWith(".js") && fs.existsSync(f) && !(u.pathname.startsWith("/alone/") && !u.pathname.endsWith("/player.min.js"));
  if (!there) return r.writeHead(404).end();
  r.writeHead(200, { "content-type": "text/javascript" }).end(fs.readFileSync(f));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const base = `http://127.0.0.1:${server.address().port}`;

/** What a visitor sees, read in the page. */
const look = () => {
  const el = document.querySelector("domcast-player"), sr = el.shadowRoot, q = (s) => sr.querySelector(s);
  const hot = q(".hot"), f = [...sr.querySelectorAll(".stage iframe")].pop(), d = f?.contentDocument;
  const o = f.getBoundingClientRect(), k = o.width / 800, b = hot?.getBoundingClientRect();
  return {
    on: !!hot?.classList.contains("on"), k,
    // 3 px of air around the element
    box: hot && [(b.x + 3 - o.x) / k, (b.y + 3 - o.y) / k, (b.width - 6) / k, (b.height - 6) / k].map(Math.round),
    mid: b && [b.x + b.width / 2, b.y + b.height / 2],
    text: q(".tip")?.hidden ? undefined : q(".tip")?.textContent, n: q(".n")?.textContent, next: q(".next")?.textContent, back: q(".back")?.getAttribute("aria-disabled"),
    log: d?.getElementById("log").textContent, input: d?.getElementById("i")?.value, focus: sr.activeElement?.className, ev: window.ev,
  };
};

/** The number of failures. */
async function check(name, b, opts = {}) {
  let bad = 0;
  const fail = (what, got, exp) => (bad++, console.error(`FAIL steps ${name} ${what}: got ${JSON.stringify(got)} want ${JSON.stringify(exp)}`));
  const same = (what, got, exp) => JSON.stringify(got) === JSON.stringify(exp) || fail(what, got, exp);
  const open = async (url, o = opts) => {
    const p = await b.newPage(o);
    p.errs = [];
    p.on("console", (m) => /error|warning/.test(m.type()) && !/^\[JavaScript Warning/.test(m.text()) && p.errs.push(m.text()));
    await p.goto(base + url);
    return p;
  };
  /** Waits until it stands at step i (or the end). */
  const at = async (p, i) => {
    await p.waitForFunction((i) => { const l = window.ev.filter((e) => e[0] !== "error").pop(); return l && (i === null ? l[0] === "finish" : l[0] === "step" && l[1].index === i); }, i, { timeout: 8000 }).catch(() => fail(`arrive ${i}`, null, i));
    return p.evaluate(look);
  };
  const lit = (i, s) => {
    const w = want[i];
    same(`step ${i} state`, [s.on, s.log, s.text, s.n, w.input && s.input], [true, w.log, w.text, `${i + 1} / ${N}`, w.input]);
    if (!s.box || s.box.some((v, j) => Math.abs(v - w.box[j]) > 2)) fail(`step ${i} box`, s.box, w.box);
  };

  // The whole demo with the pointer; the player resized halfway.
  let p = await open("/");
  for (let i = 0; i < N; i++) {
    let s = await at(p, i);
    lit(i, s);
    if (i === 0) {
      // Elsewhere: nothing but a hint.
      await p.mouse.click(600, 350);
      same("hint", await p.evaluate(() => document.querySelector("domcast-player").shadowRoot.querySelector(".hot").classList.contains("hint")), true);
      await p.waitForTimeout(150);
      same("elsewhere", (await p.evaluate(look)).ev.length, 1);
    }
    if (i === 3) {
      await p.evaluate(() => (document.querySelector("domcast-player").style.cssText = "width:360px;height:300px"));
      await p.waitForTimeout(150);
      s = await p.evaluate(look);
      if (Math.abs(s.k - 0.45) > 0.01) fail("resized", s.k, 0.45);
      lit(i, s);
    }
    if (process.env.SHOTS) await p.screenshot({ path: `${process.env.SHOTS}/${name}-${i}.png` });
    // Every visitor click here is a double click: it must move one step, not two.
    // (Taps are single; the wait keeps two of them from being a double tap, which is ignored.)
    if (opts.hasTouch) (await p.waitForTimeout(420), await p.touchscreen.tap(...s.mid));
    else await p.mouse.dblclick(...s.mid);
  }
  let s = await at(p, null);
  same("end", [s.on, s.log, s.next, s.n], [false, "nine", "Restart", `${N} / ${N}`]);
  same("events", s.ev.map((e) => (e[0] === "step" ? e[1].index : e[0])), [...want.keys(), "finish"]);
  same("detail", s.ev[0][1], { index: 0, count: N, ms: 299, nodeId: 11, text: "Press A" });
  same("console", p.errs, []);
  await p.close();

  // The keyboard alone, from the page before it; a held key is one press.
  p = await open("/");
  await at(p, 0);
  // (WebKit tabs to buttons only with a system setting.)
  if (name === "webkit") await p.evaluate(() => document.querySelector("domcast-player").shadowRoot.querySelector(".hot").focus());
  else await p.keyboard.press("Tab");
  same("tab", (await p.evaluate(look)).focus, "hot on");
  await p.keyboard.press("Enter");
  lit(1, await at(p, 1));
  await p.keyboard.press(" ");
  s = await at(p, 2);
  lit(2, s);
  same("focus kept", s.focus, "hot on");
  await p.keyboard.press("ArrowLeft");
  lit(1, await at(p, 1));
  await p.keyboard.press("ArrowRight");
  await at(p, 2);
  await p.keyboard.down("Enter");
  for (let i = 0; i < 5; i++) await p.keyboard.down("Enter");
  await p.keyboard.up("Enter");
  await at(p, 3);
  await p.waitForTimeout(300);
  same("held key", (await p.evaluate(look)).ev.length, 6);
  // Next twice at once: playback is cut short, no step is passed over. Then to the end, and again.
  const nextBtn = p.locator("domcast-player .next");
  await nextBtn.dblclick();
  lit(4, await at(p, 4));
  await p.locator("domcast-player .back").click();
  lit(3, await at(p, 3));
  for (let i = 3; i < N; i++) (await nextBtn.click(), await at(p, i + 1 < N ? i + 1 : null));
  await nextBtn.click();
  s = await at(p, 0);
  lit(0, s);
  same("first step", s.back, "true");
  // Off: the plain player, from the start. On again.
  await p.evaluate(() => document.querySelector("domcast-player").removeAttribute("steps"));
  await p.waitForFunction(() => !document.querySelector("domcast-player").shadowRoot.querySelector(".hot"));
  await p.evaluate(() => ((window.ev = []), document.querySelector("domcast-player").setAttribute("steps", "")));
  lit(0, await at(p, 0));
  await p.close();

  // With the controls: play and the scrubber still agree with the steps.
  p = await open("/?a=steps+controls+autoplay+loop");
  await at(p, 0);
  await p.locator("domcast-player").getByLabel("Play", { exact: true }).click();
  lit(1, await at(p, 1));
  await p.evaluate(() => document.querySelector("domcast-player").player.seek(1500));
  s = await p.evaluate(look);
  same("scrubbed", [s.on, s.n], [false, `5 / ${N}`]);
  await p.evaluate(() => { const { player } = document.querySelector("domcast-player"); player.play(); return player.seek(2100); });
  lit(5, await at(p, 5));
  await p.close();

  // Reduced motion: the steps, without playback between them.
  p = await open("/", { ...opts, reducedMotion: "reduce" });
  await p.evaluate(() => { window.played = 0; document.querySelector("domcast-player").player?.on("state", (s) => s.playing && window.played++); });
  await at(p, 0);
  await p.locator("domcast-player .hot").click();
  lit(1, await at(p, 1));
  same("reduced motion", await p.evaluate(() => window.played), 0);
  await p.close();

  // No clicks: plays through, says so, can be restarted.
  p = await open("/?f=/none.dcast");
  s = await at(p, null);
  same("no clicks", [s.on, s.log, s.next, s.n, p.errs.length], [false, "y", "Restart", "", 1]);
  await p.close();

  // Only player.min.js copied: said, and still a player that plays.
  p = await open("/alone/");
  await p.waitForFunction(() => window.ev.length);
  same("module missing", await p.evaluate(() => [window.ev[0][0], /steps\.min\.js/.test(window.ev[0][1]), document.querySelector("domcast-player").shadowRoot.querySelector(".bar").hidden]), ["error", true, false]);
  same("module missing, console", p.errs.some((e) => /steps\.min\.js not loaded/.test(e)), true);
  await p.close();

  // Without the attribute nothing of it is there, or fetched.
  p = await b.newPage();
  const got = [];
  p.on("request", (r) => got.push(r.url()));
  await p.goto(`${base}/?a=controls`);
  await p.waitForFunction(() => document.querySelector("domcast-player").player);
  await p.waitForTimeout(200);
  same("no attribute", [got.some((u) => u.includes("steps")), await p.evaluate(() => !!document.querySelector("domcast-player").shadowRoot.querySelector(".dcst"))], [false, false]);
  await p.close();
  return bad;
}

const env = { ...process.env, MOZ_DISABLE_CONTENT_SANDBOX: "1", MOZ_DISABLE_GMP_SANDBOX: "1", MOZ_DISABLE_RDD_SANDBOX: "1", MOZ_DISABLE_SOCKET_PROCESS_SANDBOX: "1", MOZ_DISABLE_UTILITY_SANDBOX: "1" };
const only = process.env.ENGINES?.split(",");
// Side by side: nothing here is a measurement, and each has its own browser.
await Promise.all(["chromium", "chromium-touch", "firefox", "webkit"].filter((n) => !only || only.includes(n)).map(async (name) => {
  const engine = name.split("-")[0];
  let b;
  try {
    b = engine === "chromium"
      ? await pw.chromium.launch({ executablePath: CHROME, args: ["--mute-audio", ...(process.env.CHROME_NO_SANDBOX ? ["--no-sandbox"] : [])] })
      : await pw[engine].launch({ env, ...(engine === "firefox" && { firefoxUserPrefs: { "media.volume_scale": "0.0" } }) });
  } catch (e) {
    return missing(`${name}: ${String(e.message).split("\n")[0]}`);
  }
  let failed = 0;
  try {
    failed = await check(name, b, name.endsWith("touch") ? { hasTouch: true, isMobile: true, viewport: { width: 700, height: 600 } } : {});
  } catch (e) {
    failed = 1;
    console.error(`FAIL steps ${name}: ${e.stack}`);
  } finally {
    await b.close();
  }
  if (failed) process.exitCode = 1;
  console.log(`${failed ? "FAIL" : "PASS"} steps ${name}`);
}));
server.close();
