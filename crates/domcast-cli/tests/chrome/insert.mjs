// `domcast patch --insert/--add-css` in the real player: a list that is prepended to, reordered,
// emptied and re-created around the inserted nodes shows them in place at every sampled instant,
// played and sought alike, styled by the added sheet (and only in its range).
// Run: cargo build -p domcast-cli && pnpm --filter @domcast/player build &&
//      CHROME_NO_SANDBOX=1 node crates/domcast-cli/tests/chrome/insert.mjs   (PLAYER=, DOMCAST= other builds)
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { dcast, expect, makeDoc, run } from "../../../../packages/player/tests/chrome/harness.mjs";

const here = path.dirname(new URL(import.meta.url).pathname);
const BIN = process.env.DOMCAST || path.join(here, "../../../../target/debug/domcast");
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "dc-insert-"));
const [src, out, css] = ["src.dcast", "out.dcast", "mock.css"].map((f) => path.join(dir, f));

const li = (id, text) => [id, "li", { id: `n${id}` }, [[id + 1, "#t", text]]];
const page = (ul) => [1, "#doc", {}, [[2, "html", {}, [[3, "head", {}, []], [4, "body", {}, [ul]]]]]];
const list = (id, ...items) => [id, "ul", {}, items];
const mut = (t, m) => [t, "mut", { epoch: 0, ...m }];
const doc = makeDoc({ tree: page(list(10, li(20, "a"), li(30, "b"))) }, [
  mut(300, { add: [{ p: 10, n: li(40, "first") }] }), // prepended: no `prev`
  mut(600, { rem: [20], add: [{ p: 10, prev: 30, n: li(20, "a") }] }), // moved to the end
  mut(900, { rem: [40, 30, 20] }),
  mut(1200, { add: [{ p: 10, n: li(50, "c") }] }),
  mut(1500, { rem: [10], add: [{ p: 4, n: list(60, li(70, "d")) }] }), // rendered anew
  [1800, "kf", { epoch: 0, frame: { url: "https://e.test/", title: "T", vp: { w: 800, h: 500, dpr: 1 }, scroll: [0, 0], sheets: [], tree: page(list(60, li(70, "d"))) } }],
  mut(2100, { add: [{ p: 60, n: li(80, "e") }] }),
]);
fs.writeFileSync(src, dcast(doc));
fs.writeFileSync(css, "li + .new { width: 77px } /* </style> */");
const patch = (...args) => execFileSync(BIN, ["patch", src, "-o", out, "--force", ...args], { encoding: "utf8" });

const shown = (...items) => items.map((i) => `${i} [new 77]`).join(" ");
const instants = [
  [0, shown("a", "b")], [299, shown("a", "b")], [300, shown("first", "a", "b")], [450, shown("first", "a", "b")],
  [600, shown("first", "b", "a")], [899, shown("first", "b", "a")], [900, ""], [1000, ""], [1200, shown("c")],
  [1500, shown("d")], [1700, shown("d")], [1800, shown("d")], [2100, shown("e", "d")], [2900, shown("e", "d")],
];
const body = `
const see = () => [...d.querySelectorAll("ul > *")].map((n) => n.className ? "[new " + n.offsetWidth + "]" : n.textContent).join(" ");
const ts = ${JSON.stringify(instants.map(([t]) => t))};
r.played = []; r.sought = [];
for (const t of ts) { if (t) await p.playUntil(t); else await p.seek(0); r.played.push(see()); }
for (const t of [...ts].reverse()) { await p.seek(t); r.sought.unshift(see()); }`;

patch("--insert", "li@after=<div class=new></div>", "--add-css", css);
const want = instants.map(([, s]) => s);
expect("insert after each item", (await run({ file: fs.readFileSync(out), body })).result, { played: want, sought: want });

// At the end of the list, from 0.4 s to 1.6 s: last whatever is added, gone with its range.
patch("--insert", "ul@append=<li class=end></li>", "--range", "0.4s..1.6s");
const end = `const see = () => { const n = d.querySelector(".end"); return n ? n === n.parentNode.lastElementChild && n.parentNode.children.length : -1; };` + body.slice(body.indexOf("const ts"));
const ranged = [-1, -1, -1, 4, 4, 4, 1, 1, 2, 2, -1, -1, -1, -1];
expect("insert at the end, in a range", (await run({ file: fs.readFileSync(out), body: end })).result, { played: ranged, sought: ranged });
fs.rmSync(dir, { recursive: true, force: true });
