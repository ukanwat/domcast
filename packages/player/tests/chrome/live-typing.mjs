// Typed text the page has not shown yet, in a font here only as a subset without its characters:
// it is never painted in another font. The local echo keeps its place (value, caret) unpainted
// until the page's own frame and the larger subset are here; the text around it stays painted.
// What draws each character is the engine's answer (CSS.getPlatformFontsForNode); the pixels before
// and after are compared with the whole font's.
// A character a face here has, in the face the page draws it with (the font list, each family whole
// or known to be nowhere), is painted at once instead, and an input method's text stays painted
// through its commit; without such a face its whole word goes, and comes back, in one step.
// Run: pnpm build && node tests/chrome/live-typing.mjs  (see live-stub.mjs; SUBSET=the built `subset`
// example of domcast-opt; skipped without it)
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { check, runLive } from "./live-stub.mjs";

const here = path.dirname(new URL(import.meta.url).pathname);
const SUBSET = process.env.SUBSET || path.join(here, "../../../../target/debug/examples/subset");
const file = ["/System/Library/Fonts/Supplemental/Arial.ttf", "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf"].find((p) => fs.existsSync(p));
if (!file || !fs.existsSync(SUBSET)) {
  console.log("skipped: no font, or no subset tool (cargo build -p domcast-opt --features harfbuzz --example subset)");
  process.exit(0);
}
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "dc-typing-"));
const ascii = Array.from({ length: 95 }, (_, i) => String.fromCharCode(32 + i)).join("");
const sub = (chars) => {
  execFileSync(SUBSET, [file, chars, path.join(tmp, "s.ttf")]);
  return fs.readFileSync(path.join(tmp, "s.ttf")).toString("base64");
};
const fonts = { s1: sub(ascii), s2: sub(`${ascii}Жж`), whole: fs.readFileSync(file).toString("base64") };
const HASH = "00000000000000f0";

const run = (whole, others) =>
  runLive({
    control: true,
    page: `
    const F = ${JSON.stringify(fonts)};
    const raw = (b) => Uint8Array.from(atob(b), (c) => c.charCodeAt(0));
    // The page: what is typed is its value 400 ms later; the larger subset lands 500 ms after that.
    let value = "ab";
    srv.onInput = ({ s, in: list }) => setTimeout(() => {
      const typed = list.filter((i) => i.k === "key" && i.t === "keyDown").map((i) => i.text).join("");
      if (!typed) return srv.send(0x27, { s, seq: null });
      value += typed;
      const fresh = typed.includes("Ж") && !window.__sent;
      if (fresh && ${!whole}) { window.__sent = true; srv.send(10, { hash: "${HASH}", sub: 2, lacks: "Жж" }); setTimeout(() => { srv.asset("${HASH}", "font/ttf", raw(F.s2), 2); window.__s2 = performance.now(); }, 500); }
      const seq = srv.events([[srv.now(), "inp", { epoch: 0, id: 7, val: value }]]);
      srv.send(0x27, { s, seq });
    }, 400);
    const p = await player(() => {
      srv.kf(0, tree("input{font:32px Plat,monospace;width:500px;margin:8px;caret-color:transparent;outline:none;border:0;padding:0}", [7, "input", { id: "i", style: "color:rgb(0,0,80)" }]), {
        fonts: '@font-face{font-family:"Plat";src:url("dcast://a/${HASH}")}', inputs: [{ id: 7, val: "ab" }] });
      ${whole ? `srv.asset("${HASH}", "font/ttf", raw(F.whole));` : `srv.asset("${HASH}", "font/ttf", raw(F.s1), 1);`}
    });
    await until(() => shown().getElementById("i")?.value === "ab" && [...shown().fonts].some((f) => f.status === "loaded"));
    const i = shown().getElementById("i");
    window.__box = i.getBoundingClientRect().height;
    i.focus(); i.setSelectionRange(2, 2);
    window.__p = p; window.__ready = true;
    await until(() => window.__finish, 20000);
    return { value: i.value, page: value, style: i.getAttribute("style"), box: [window.__box, i.getBoundingClientRect().height], s2: window.__s2, faces: [...shown().fonts].filter((f) => !f.family.includes("dc-")).length, stats: p.predictionStats().edits };`,
    drive: async ({ call, ev }) => {
      for (let n = 0; n < 200 && !(await ev("window.__ready")); n++) await new Promise((r) => setTimeout(r, 50));
      await call("DOM.enable");
      await call("CSS.enable");
      /** The value, and what the engine draws it with: glyphs by font. */
      const look = async () => {
        const { nodes } = await call("DOM.getFlattenedDocument", { depth: -1, pierce: true });
        const input = nodes.find((n) => n.nodeName === "INPUT" && n.attributes.includes("i"));
        const inner = nodes.find((n) => n.nodeName === "DIV" && n.parentId === nodes.find((x) => x.parentId === input.nodeId && x.nodeName === "#document-fragment")?.nodeId) ?? input;
        const { fonts: used } = await call("CSS.getPlatformFontsForNode", { nodeId: inner.nodeId });
        const [value, held, at] = await ev("(() => { const i = shown().getElementById('i'); return [i.value, i.style.fontFamily, performance.now()]; })()");
        return { value, at, held, fonts: Object.fromEntries(used.map((f) => [`${f.familyName}${f.isCustomFont ? "" : " (system)"}`, f.glyphCount])) };
      };
      const shot = async () => (await call("Page.captureScreenshot", { format: "png" })).data;
      const type = async (c) => {
        const vk = c.charCodeAt(0);
        await call("Input.dispatchKeyEvent", { type: "keyDown", key: c, text: c, unmodifiedText: c, windowsVirtualKeyCode: vk & 255 });
        await call("Input.dispatchKeyEvent", { type: "keyUp", key: c, windowsVirtualKeyCode: vk & 255 });
      };
      if (others) {
        // (Text without a key: this page never answers it, so all of it stays held.)
        const seen = [];
        for (const text of others) {
          await call("Input.insertText", { text });
          seen.push(await look());
        }
        await ev("window.__finish = true");
        return seen;
      }
      const out = { before: await look(), looks: [], shots: [await shot()] };
      for (const c of "Жc") await type(c);
      out.typed = await look();
      out.shots.push(await shot());
      for (const end = Date.now() + 1500; Date.now() < end; ) out.looks.push(await look());
      out.shots.push(await shot());
      // Again, now that the page has shown it: painted at once.
      await type("Ж");
      out.again = await look();
      await new Promise((r) => setTimeout(r, 700));
      await ev("window.__finish = true");
      return out;
    },
  });

// Characters a browser draws in one font with what is next to them, or picks a font for by itself.
const others = ["😀", "❤️", "👩‍💻", "漢", "n", "\u0301", "ﬁ", "☎", "ש"];
const held = (await run(false, others)).driven;
const live = await run(false);
const whole = await run(true);
const { driven: d, result: r } = live;
const total = (l) => Object.values(l.fonts).reduce((a, b) => a + b, 0);
const all = [d.before, d.typed, ...d.looks, d.again];
if (process.env.PNG_DIR) d.shots.forEach((s, i) => fs.writeFileSync(`${process.env.PNG_DIR}/typing-${i}.png`, Buffer.from(s, "base64")));
const early = d.looks.filter((l) => l.at < r.s2);
const late = d.looks.filter((l) => l.at > r.s2 + 150);
check("other characters not shown yet", {
  "none is drawn by a font of this machine": held.every((l) => !Object.keys(l.fonts).some((f) => f.endsWith("(system)"))),
  "all are in the value": held.at(-1).value === `ab${others.join("")}`,
}, held);
check("typing outside the subset", {
  "the text is there at once, in the replica's value": d.typed.value === "abЖc",
  "no character is ever drawn by a font of this machine": all.every((l) => !Object.keys(l.fonts).some((f) => f.endsWith("(system)"))),
  "until the larger subset is here it is not painted, and the rest is": early.length > 3 && [d.typed, ...early].every((l) => l.fonts.Arial === 3 || l.fonts["Liberation Sans"] === 3),
  "then it is, in the page's font": late.length > 3 && late.every((l) => total(l) === 4 && Object.keys(l.fonts).length === 1 && !l.held.includes("dc-hold")),
  "the pixels are the whole font's before and after": d.shots[0] === whole.driven.shots[0] && d.shots[2] === whole.driven.shots[2] && d.shots[1] !== d.shots[0],
  "a character the page has shown is painted at once": total(d.again) === 5 && !d.again.held.includes("dc-hold"),
  "the input is as the page has it afterwards": r.value === "abЖcЖ" && r.page === r.value && r.style === "color:rgb(0,0,80)" && r.box[0] === r.box[1] && r.faces === 1,
  "no error": !live.errors.length && !whole.errors.length,
}, { before: d.before, typed: d.typed, early: early.at(-1), late: late.at(-1), again: d.again, r, errors: live.errors, n: [early.length, late.length] });

// Which characters are painted before the page answers: by what is here of the fonts of the input.
const latin = ["/System/Library/Fonts/Supplemental/Impact.ttf", "/System/Library/Fonts/Supplemental/Andale Mono.ttf"].find((p) => fs.existsSync(p));
const noCyr = path.join(tmp, "latin.ttf");
execFileSync(SUBSET, [latin ?? file, ascii, noCyr]);
const F2 = { ...fonts, latin: fs.readFileSync(noCyr).toString("base64") };
const H = (n) => `00000000000000f${n}`;
const face = (family, src, more = "") => `@font-face{font-family:"${family}";src:${src};font-weight:400;font-style:normal;${more}}`;
const ref = (n) => `url("dcast://a/${H(n)}")`;
const typing = ({ css = "", rules, send, family, steps, answer = 600 }) =>
  runLive({
    control: true,
    page: `
    const F = ${JSON.stringify(F2)};
    const raw = (b) => Uint8Array.from(atob(b), (c) => c.charCodeAt(0));
    let value = "ab";
    srv.onInput = ({ s, in: list }) => setTimeout(() => {
      value += list.filter((i) => i.k === "text").map((i) => i.text).join("");
      srv.send(0x27, { s, seq: srv.events([[srv.now(), "inp", { epoch: 0, id: 7, val: value }]]) });
    }, ${answer});
    await player(() => {
      srv.kf(0, tree(${JSON.stringify(css)} + "input{font:32px " + ${JSON.stringify(family)} + ";width:500px;margin:8px;caret-color:transparent;outline:none;border:0;padding:0}", [7, "input", { id: "i" }]), {
        fonts: ${JSON.stringify(rules)}, inputs: [{ id: 7, val: "ab" }] });
      for (const [h, f, sub] of ${JSON.stringify(send)}) srv.asset(h, "font/ttf", raw(F[f]), sub);
    });
    await until(() => shown()?.getElementById("i")?.value === "ab");
    await sleep(200);
    const i = shown().getElementById("i");
    i.focus(); i.setSelectionRange(2, 2);
    // What each frame shows: the text, and which of its characters are held.
    window.__frames = [];
    const tick = () => { const h = i.style.fontFamily.includes("dc-hold") ? [...shown().fonts].find((f) => f.family.includes("dc-hold"))?.unicodeRange ?? "?" : ""; const k = i.value + "|" + h;
      if (window.__frames.at(-1) !== k) window.__frames.push(k); requestAnimationFrame(tick); };
    tick();
    window.__ready = true;
    await until(() => window.__finish, 20000);
    return window.__frames;`,
    drive: async ({ call, ev }) => {
      for (let n = 0; n < 200 && !(await ev("window.__ready")); n++) await new Promise((r) => setTimeout(r, 50));
      await call("DOM.enable");
      await call("CSS.enable");
      const look = async () => {
        const { nodes } = await call("DOM.getFlattenedDocument", { depth: -1, pierce: true });
        const input = nodes.find((n) => n.nodeName === "INPUT" && n.attributes.includes("i"));
        const inner = nodes.find((n) => n.nodeName === "DIV" && n.parentId === nodes.find((x) => x.parentId === input.nodeId && x.nodeName === "#document-fragment")?.nodeId) ?? input;
        const { fonts: used } = await call("CSS.getPlatformFontsForNode", { nodeId: inner.nodeId });
        return { value: await ev("shown().getElementById('i').value"), fonts: Object.fromEntries(used.map((f) => [`${f.familyName}${f.isCustomFont ? "" : " (system)"}`, f.glyphCount])), png: (await call("Page.captureScreenshot", { format: "png" })).data };
      };
      const out = [];
      for (const [method, params] of steps) {
        await call(method, params);
        out.push(await look());
      }
      await new Promise((r) => setTimeout(r, answer + 400));
      out.push(await look());
      await ev("window.__finish = true");
      return out;
    },
  });
const insert = (text) => [["Input.insertText", { text }]];
const compose = (...texts) => [...texts.map((text) => ["Input.imeSetComposition", { text, selectionStart: text.length, selectionEnd: text.length }]), ...insert(texts.at(-1))];
const NAME = file.includes("Arial") ? "Arial" : "Liberation Sans";
const plat = face("Plat", ref(0));
const none = face("Gone", 'local("dc-none")');
const other = face("Latin", ref(1));
const cases = {
  "a whole font": [true, { rules: plat, family: "Plat,monospace", send: [[H(0), "whole"]] }],
  "a subset with it": [true, { rules: plat, family: "Plat,monospace", send: [[H(0), "s2", 1]] }],
  "a subset without it": [false, { rules: plat, family: "Plat,monospace", send: [[H(0), "s1", 1]] }],
  "a whole font without it, then one with it": [true, { rules: other + plat, family: "Latin,Plat,monospace", send: [[H(1), "latin"], [H(0), "whole"]] }],
  "a subset without it, then one with it": [false, { rules: other + plat, family: "Latin,Plat,monospace", send: [[H(1), "latin", 1], [H(0), "whole"]] }],
  "a name the page has no font for, then one with it": [true, { rules: none + plat, family: "Gone,Plat,monospace", send: [[H(0), "whole"]] }],
  "a name nothing is known of first": [false, { rules: plat, family: "Whoknows,Plat,monospace", send: [[H(0), "whole"]] }],
  "a font still on its way first": [false, { rules: other + plat, family: "Latin,Plat,monospace", send: [[H(0), "whole"]] }],
  "a font of another range first": [true, { rules: face("Latin", ref(1), "unicode-range:U+0-FF;") + plat, family: "Latin,Plat,monospace", send: [[H(1), "latin"], [H(0), "whole"]] }],
  "another weight": [false, { rules: plat, css: "input{font-weight:700!important}", family: "Plat,monospace", send: [[H(0), "whole"]] }],
  "the page's own web font": [true, { rules: "", css: face("Web", ref(0)), family: "Web,monospace", send: [[H(0), "whole"]] }],
  "no list font has it": [false, { rules: other, family: "Latin,monospace", send: [[H(1), "latin"]] }],
};
// (Four browsers at a time.)
const got = [];
const todo = Object.entries(cases).filter(([k]) => k.includes(process.env.ONLY ?? ""));
await Promise.all(Array.from({ length: 4 }, async () => {
  for (let t; (t = todo.shift()); ) got.push([t[0], await typing({ ...t[1][1], steps: insert("Ж") })]);
}));
const rows = {}, info = {};
for (const g of got) {
  const [k, { driven: [at, end], result: frames, errors }] = g;
  const paints = cases[k][0];
  const heldEver = frames.some((x) => !x.endsWith("|"));
  // Painted: by the page's font (its glyph count, no other font), at once, and nothing changes later.
  rows[`${k}: ${paints ? "painted at once, and never changes" : "not painted until the page has"}`] =
    at.value === "abЖ" && !errors.length && (paints ? !heldEver && at.fonts[NAME] >= 1 && !Object.keys(at.fonts).some((f) => f.endsWith("(system)")) && at.png === end.png : heldEver && !Object.keys(at.fonts).some((f) => f.endsWith("(system)")) && at.png !== end.png);
  info[k] = { at: at.fonts, end: end.fonts, frames, same: at.png === end.png };
}
const shot = (k) => got.find((g) => g[0] === k)?.[1].driven[0].png;
if (!process.env.ONLY) rows["a subset's pixels are the whole font's, before the page answers"] = shot("a subset with it") === shot("a whole font");
check("typing by what is here", rows, info);

const word = async (send, texts) => typing({ rules: plat, family: "Plat,monospace", send, steps: compose(...texts) });
const [here1, gone1] = await Promise.all([word([[H(0), "whole"]], ["ж", "жы", "жыa"]), word([[H(0), "s1", 1]], ["ж", "жы", "жыz"])]);
const holds = (r) => r.result.map((x) => x.split("|"));
check("an input method's text", {
  "with a face here: painted on every frame, through the commit": holds(here1).every(([, h]) => !h) && here1.driven.at(-2).png === here1.driven.at(-1).png && here1.driven.at(-1).value === "abжыa",
  "without: visible while composed": holds(gone1).filter(([v]) => v !== "ab" && v !== "abжыz").every(([, h]) => !h),
  "then its whole word is held, in one step": holds(gone1).filter(([, h]) => h).length === 1 && ["U+436", "U+44B", "U+7A"].every((u) => holds(gone1).find(([, h]) => h)[1].toUpperCase().includes(u)),
  "and painted again in one step": !holds(gone1).at(-1)[1] && holds(gone1).filter(([v, h], i, l) => i && !h && l[i - 1][1]).length === 1,
  "nothing else is hidden": gone1.driven.at(-2).fonts[NAME] === 2,
}, { here: [here1.result, here1.driven.map((d) => d.fonts)], gone: [gone1.result, gone1.driven.map((d) => d.fonts)] });
