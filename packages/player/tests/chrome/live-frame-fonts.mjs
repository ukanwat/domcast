// Real-Chrome check of the platform fonts of nested frames in the live viewer (SCHEMA.md §3.3): a
// frame's own rules map its text, at any depth, and only there.
//   1. A new page is shown once the fonts of the text in its frames are here, not before.
//   2. `mut.frameFonts` maps a name a frame has begun to use, in that frame alone.
//   3. The bytes that replace a font's subset (another face here, to tell them apart) reach frames.
// Run: pnpm build && node tests/chrome/live-frame-fonts.mjs  (CHROME=path, CHROME_NO_SANDBOX=1 inside
// sandboxes, DIST=another build's directory)
import fs from "node:fs";
import { runLive } from "./live-stub.mjs";

const D = "/System/Library/Fonts/Supplemental";
const paths = [`${D}/Andale Mono.ttf`, `${D}/Chalkduster.ttf`].every((p) => fs.existsSync(p)) ? [`${D}/Andale Mono.ttf`, `${D}/Chalkduster.ttf`] : ["/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf", "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf"];
if (!paths.every((p) => fs.existsSync(p))) {
  console.log("skipped: no fonts");
  process.exit(0);
}
const [a, b] = paths.map((p) => fs.readFileSync(p).toString("base64"));
const { result: r, errors } = await runLive({
  page: `
const raw = (s) => Uint8Array.from(atob(s), (c) => c.charCodeAt(0)), A = raw("${a}"), B = raw("${b}");
const face = (n, h) => '@font-face{font-family:"' + n + '";src:local("dc-none"),url("dcast://a/' + h + '");font-weight:400;font-style:normal}';
const H1 = "00000000000000a1", H2 = "00000000000000b2", T = "Quick iii WWW";
const p = (id, fam) => [id, "p", { id: "p" + id, style: "display:table;white-space:nowrap;margin:0;font:20px " + fam + ",serif" }, [[id + 1, "#t", T]]];
const frame = (id, fonts, ...body) => [id, "iframe", { width: "400", height: "120" }, [[id + 1, "#f", { url: "https://e.test/f" + id, title: "", vp: { w: 400, h: 120, dpr: 1 }, scroll: [0, 0], sheets: [], fonts,
  tree: [id + 2, "#doc", {}, [[id + 3, "html", {}, [[id + 4, "body", {}, body]]]]] }]]];
// Widths by hand: what each face makes of the text.
for (const [n, x] of [["RefA", A], ["RefB", B]]) document.fonts.add(await new FontFace(n, x).load());
const width = (fam) => { const s = document.body.appendChild(document.createElement("p")); s.style.cssText = "position:absolute;white-space:nowrap;margin:0;font:20px " + fam + ",serif"; s.textContent = T; const w = s.getBoundingClientRect().width; s.remove(); return w; };
const want = { a: width("RefA"), b: width("RefB"), none: width("Nope") };
const find = (d, id) => { const e = d.getElementById(id); if (e) return e; for (const f of d.querySelectorAll("iframe")) { const x = f.contentDocument && find(f.contentDocument, id); if (x) return x; } };
const w = (id) => { const e = find(shown(), id); return e ? e.getBoundingClientRect().width : null; };
await player(() => srv.kf(1, tree("", p(10, "Plat"), frame(20, face("Plat", H1), p(30, "Plat"), frame(40, face("Plat", H1), p(50, "Plat"), p(60, "Late"))))));
const isUp = () => { const f = [...document.querySelectorAll("#stage iframe")].find((f) => f.style.visibility !== "hidden"); return !!(f && f.contentDocument && find(f.contentDocument, "p30")) && document.getElementById("stage").style.visibility !== "hidden"; };
await sleep(600);
const early = isUp();
srv.asset(H1, "font/ttf", A, 1);
const up = await until(isUp);
const first = { top: w("p10"), frame: w("p30"), inner: w("p50"), late: w("p60") };
srv.asset(H2, "font/ttf", A);
srv.events([[srv.now(), "mut", { epoch: 1, frameFonts: [[41, face("Plat", H1) + face("Late", H2)]] }]]);
const mapped = await until(() => Math.abs(w("p60") - want.a) < 0.1, 2000);
const others = { top: w("p10"), frame: w("p30") };
srv.asset(H1, "font/ttf", B);
const swapped = await until(() => Math.abs(w("p30") - want.b) < 0.1 && Math.abs(w("p50") - want.b) < 0.1, 2000);
// New pages whose frame is rebuilt, or goes, while the page is not shown yet: before its font's
// bytes come, and while they load.
const gone = {};
let n = 1;
for (const how of ["rebuilt", "removed"]) for (const when of ["before", "loading"]) {
  const h = "00000000000000c" + ++n, name = how + " " + when;
  srv.kf(n, tree("", p(10, "Plat"), frame(20, face("Plat", h), p(30, "Plat"), p(70 + n, "Plat"))));
  await sleep(200);
  const change = () => srv.events([[srv.now(), "mut", { epoch: n, rem: [20], add: how === "rebuilt" ? [{ p: 6, prev: 10, n: frame(20, face("Plat", h), p(30, "Plat"), p(80 + n, "Plat")) }] : [] }]]);
  if (when === "before") { change(); await sleep(100); srv.asset(h, "font/ttf", A); }
  else { srv.asset(h, "font/ttf", A); change(); for (let i = 0; i < 12 && document.querySelectorAll("#stage iframe").length > 1; i++) { await sleep(i % 3 * 4); change(); } }
  const id = how === "rebuilt" ? "p" + (80 + n) : "p10";
  gone[name] = await until(() => { const e = find(shown(), id); return e && !find(shown(), "p" + (70 + n)) && document.querySelectorAll("#stage iframe").length === 1; }, 2500);
}
return { gone, want, early, up, first, mapped, others, swapped, end: { frame: w("p30"), inner: w("p50") } };`,
});
const near = (x, y) => Math.abs(x - y) < 0.1;
const checks = {
  "the faces and the fallback differ": !near(r.want.a, r.want.b) && !near(r.want.a, r.want.none),
  "the page waits for the font of its frames' text": !r.early && r.up,
  "a frame's text is in its own face from the first paint, at any depth": near(r.first.frame, r.want.a) && near(r.first.inner, r.want.a),
  "its rules are its own": near(r.first.top, r.want.none) && near(r.first.late, r.want.none),
  "frameFonts maps a name in that frame": r.mapped && near(r.others.top, r.want.none),
  "a replaced font reaches the frames": r.swapped,
  "a frame rebuilt or gone meanwhile does not keep the page from showing": Object.values(r.gone).every(Boolean),
  "no errors": !errors.length,
};
let ok = true;
for (const [k, v] of Object.entries(checks)) {
  ok &&= v;
  console.log(`${v ? "ok  " : "FAIL"} ${k}`);
}
console.log(JSON.stringify({ r, errors }));
process.exit(ok ? 0 : 1);
