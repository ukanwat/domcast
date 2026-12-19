// Typed text the page has not shown yet, in a font here only as a subset without its characters:
// it is never painted in another font. The local echo keeps its place (value, caret) unpainted
// until the page's own frame and the larger subset are here; the text around it stays painted.
// What draws each character is the engine's answer (CSS.getPlatformFontsForNode); the pixels before
// and after are compared with the whole font's.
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
    return { value: i.value, page: value, style: i.getAttribute("style"), box: [window.__box, i.getBoundingClientRect().height], s2: window.__s2, faces: shown().fonts.size, stats: p.predictionStats().edits };`,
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
