// Text that no key typed (the emoji picker, an accent chosen over a letter, a suggestion, a paste
// from the menu, a drop, autofill, an input method) reaches the page exactly once, on the
// viewer's local echo in an input and through the offscreen keyboard elsewhere. The page here is a
// model of the server and the page: it does what each input says (crates/domcast-stream
// control.rs) and answers with its value; the replica and the page must agree at the end, and a
// key typed afterwards must land in the same place in both.
// Run: pnpm build && node tests/chrome/live-input.mjs  (see live-stub.mjs)
import { check, runLive } from "./live-stub.mjs";

const page = `
  // The page's inputs: value and selection, by id; the focused one.
  const f = { 7: { v: "ab", a: 2, b: 2 }, 8: { v: "", a: 0, b: 0 } };
  let focus = null, other = "";
  const put = (x, text) => { x.v = x.v.slice(0, x.a) + text + x.v.slice(x.b); x.a = x.b = x.a + text.length; };
  window.__f = f; window.__sent = []; window.__other = () => other;
  const boxes = { 7: [8, 48], 8: [58, 98] };
  srv.onInput = ({ s, in: list }) => {
    window.__sent.push(...list.filter((i) => i.k === "text"));
    setTimeout(() => {
      const evs = [];
      for (const i of list) {
        if (i.k === "mouse" && i.t === "mousePressed") {
          focus = Object.keys(boxes).find((k) => i.y >= boxes[k][0] && i.y < boxes[k][1]) ?? null;
          if (focus) f[focus].a = f[focus].b = f[focus].v.length;
          evs.push([srv.now(), "ptr", { epoch: 0, k: "move", x: i.x, y: i.y, focus: focus ? +focus : null }]);
        }
        const x = f[i.id !== undefined && i.k === "text" ? (focus = i.id) : focus];
        if (i.k === "text") {
          if (x && i.sel) [x.a, x.b] = i.sel.map((n) => Math.min(n, x.v.length));
          x ? put(x, i.text) : (other += i.text);
        }
        if (i.k === "key" && i.t !== "keyUp") {
          if (i.commands?.includes("selectAll") && x) [x.a, x.b] = [0, x.v.length];
          else if (i.key === "Backspace" && x) { if (x.a === x.b) x.a = Math.max(0, x.a - 1); put(x, ""); }
          else if (i.key === "ArrowLeft" && x) x.a = x.b = Math.max(0, x.a - 1);
          else if (i.text) x ? put(x, i.text) : (other += i.text);
        }
      }
      for (const id of [7, 8]) evs.push([srv.now(), "inp", { epoch: 0, id, val: f[id].v }]);
      const seq = srv.events(evs);
      srv.send(0x27, { s, seq });
    }, 60);
  };
  const p = await player(() => srv.kf(0, tree("input,div{display:block;box-sizing:border-box;font:20px Arial;width:400px;height:40px;margin:8px 8px 10px;padding:0 8px}body{margin:0;overflow:hidden}",
    [7, "input", { id: "i" }], [8, "input", { id: "j", name: "email", autocomplete: "email" }], [9, "div", { id: "ce", contenteditable: "true" }, [[10, "#t", "rich"]]]), { inputs: [{ id: 7, val: "ab" }] }));
  await until(() => shown()?.getElementById("i")?.value === "ab");
  window.__p = p; window.__ready = true;
  await until(() => window.__finish, 30000);
  return {};`;

const drive = (steps) => async ({ call, ev }) => {
  await call("Emulation.setDeviceMetricsOverride", { width: 600, height: 300, deviceScaleFactor: 1, mobile: false });
  for (let n = 0; n < 200 && !(await ev("window.__ready")); n++) await new Promise((r) => setTimeout(r, 50));
  const click = async (x, y) => {
    for (const type of ["mousePressed", "mouseReleased"]) await call("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1, buttons: type === "mousePressed" ? 1 : 0 });
  };
  const key = async (k, more = {}) => {
    const text = k.length === 1 ? k : undefined;
    const vk = { Backspace: 8, ArrowLeft: 37 }[k] ?? k.toUpperCase().charCodeAt(0);
    await call("Input.dispatchKeyEvent", { type: text ? "keyDown" : "rawKeyDown", key: k, text, unmodifiedText: text, windowsVirtualKeyCode: vk, ...more });
    await call("Input.dispatchKeyEvent", { type: "keyUp", key: k, windowsVirtualKeyCode: vk });
  };
  const quiet = () => ev("until(() => window.__p.predictionStats().pending === 0).then(() => sleep(150))");
  const reset = async () => {
    await quiet();
    await ev("window.__sent.length = 0");
  };
  const look = () => ev("({ here: [shown().getElementById('i').value, shown().getElementById('j').value], page: [window.__f[7].v, window.__f[8].v], other: window.__other(), texts: window.__sent.map((i) => i.text) })");
  const out = {};
  for (const [name, step] of Object.entries(steps)) {
    await reset();
    await step({ call, ev, click, key, quiet });
    const at = await look();
    await quiet();
    out[name] = { at, end: await look() };
  }
  await ev("window.__finish = true");
  return out;
};
/** Sets the field's text and caret as a user would have them, in the replica and on the page. */
const start = (v, a, b = a) => async ({ ev, click }) => {
  await click(300, 28);
  await ev(`(async () => { await until(() => window.__p.predictionStats().pending === 0); await sleep(120);
    Object.assign(window.__f[7], { v: ${JSON.stringify(v)}, a: ${a}, b: ${b} });
    srv.events([[srv.now(), "inp", { epoch: 0, id: 7, val: ${JSON.stringify(v)} }]]); await sleep(60);
    const i = shown().getElementById("i"); if (i.value !== ${JSON.stringify(v)}) i.value = ${JSON.stringify(v)};
    i.focus(); i.setSelectionRange(${a}, ${b}); window.__sent.length = 0; })()`);
};
const doc = "const i = shown().getElementById('i'), d = i.ownerDocument;";

const { driven: d, errors } = await runLive({
  control: true,
  page,
  drive: drive({
    // The emoji picker: insertText, no key.
    emoji: async (c) => { await start("ab", 1)(c); await c.call("Input.insertText", { text: "😀" }); },
    "emoji over a selection": async (c) => { await start("abcd", 1, 3)(c); await c.call("Input.insertText", { text: "😀" }); },
    "emoji, then keys": async (c) => { await start("ab", 1)(c); await c.call("Input.insertText", { text: "é" }); await c.key("x"); await c.key("y"); },
    // The character just before the caret again: where it went is the caret's, not a guess.
    "the same letter": async (c) => { await start("aab", 1)(c); await c.call("Input.insertText", { text: "a" }); await c.key("x"); },
    // Press and hold: an accent replaces the letter typed (the browser selects it by itself: the
    // page's caret is still after it).
    accent: async (c) => {
      await start("caf", 3)(c);
      await c.key("e");
      await c.ev(`(() => { ${doc} i.setSelectionRange(3, 4); })()`);
      await c.call("Input.insertText", { text: "é" });
    },
    // A spelling suggestion: insertReplacementText for a word in the middle.
    suggestion: async (c) => {
      await start("teh cat", 3)(c);
      await c.ev(`(() => { ${doc} i.dispatchEvent(new (d.defaultView.InputEvent)("beforeinput", { inputType: "insertReplacementText", data: "the", bubbles: true, cancelable: true, composed: true }));
        i.setRangeText("the", 0, 3, "end"); i.dispatchEvent(new (d.defaultView.InputEvent)("input", { inputType: "insertReplacementText", data: "the", bubbles: true, composed: true })); })()`);
      await c.key("!");
    },
    // Paste: a paste event and the browser's own insertion, as from its menu (headless Chrome pastes
    // only on its shortcut, whose keydown the viewer leaves alone). An input drops the line break.
    paste: async (c) => {
      await start("ab", 1)(c);
      await c.ev(`navigator.clipboard.writeText("pasted\\ntext")`);
      const k = { key: "v", code: "KeyV", windowsVirtualKeyCode: 86, modifiers: process.platform === "darwin" ? 4 : 2 };
      await c.call("Input.dispatchKeyEvent", { type: "rawKeyDown", ...k, commands: ["paste"] });
      await new Promise((r) => setTimeout(r, 150));
      await c.call("Input.dispatchKeyEvent", { type: "keyUp", ...k });
    },
    // Text dragged from another application and dropped into a field without focus.
    drop: async (c) => {
      const data = { items: [{ mimeType: "text/plain", data: "dropped" }], dragOperationsMask: 1 };
      for (const type of ["dragEnter", "dragOver", "drop"]) await c.call("Input.dispatchDragEvent", { type, x: 200, y: 78, data });
      await new Promise((r) => setTimeout(r, 100));
      await c.key("!");
    },
    "drop on rich text": async (c) => {
      const data = { items: [{ mimeType: "text/plain", data: "dropped" }], dragOperationsMask: 1 };
      for (const type of ["dragEnter", "dragOver", "drop"]) await c.call("Input.dispatchDragEvent", { type, x: 200, y: 126, data });
    },
    // Autofill: the browser sets a field that has no focus, with a plain input event.
    autofill: async (c) => {
      await start("ab", 2)(c);
      await c.ev(`(() => { ${doc} const j = d.getElementById("j"); j.value = "a@b.test"; j.dispatchEvent(new (d.defaultView.Event)("input", { bubbles: true, composed: true })); j.dispatchEvent(new (d.defaultView.Event)("change", { bubbles: true })); })()`);
    },
    // An input method: composed over several steps, committed once.
    "input method": async (c) => {
      await start("ab", 1)(c);
      for (const text of ["n", "ni", "你"]) await c.call("Input.imeSetComposition", { text, selectionStart: text.length, selectionEnd: text.length });
      await c.call("Input.insertText", { text: "你" });
      await c.key("x");
    },
    "input method over a selection": async (c) => {
      await start("abcd", 1, 3)(c);
      await c.call("Input.imeSetComposition", { text: "é", selectionStart: 1, selectionEnd: 1 });
      await c.call("Input.insertText", { text: "é" });
    },
    // No field: the offscreen keyboard has the focus.
    "emoji on the page": async (c) => { await c.click(300, 220); await c.quiet(); await c.call("Input.insertText", { text: "😀" }); },
    "input method on the page": async (c) => {
      await c.call("Input.imeSetComposition", { text: "ni", selectionStart: 2, selectionEnd: 2 });
      await c.call("Input.insertText", { text: "你" });
    },
    "a key on the page": async (c) => { await c.key("k"); },
  }),
});
const want = {
  emoji: ["a😀b", 1],
  "emoji over a selection": ["a😀d", 1],
  "emoji, then keys": ["aéxyb", 1],
  "the same letter": ["aaxab", 1],
  accent: ["café", 1],
  suggestion: ["the! cat", 1],
  paste: ["apasted textb", 1],
  "input method": ["a你xb", 1],
  "input method over a selection": ["aéd", 1],
};
const rows = {};
for (const [k, [v, n]] of Object.entries(want)) {
  const { at, end } = d[k];
  rows[`${k}: shown at once, on the page once`] = end.here[0] === end.page[0] && at.here[0] === end.here[0] && end.texts.length === n && end.page[0] === v;
}
rows["drop: in the field it was dropped on, once"] = d.drop.end.page[1] === "dropped!" && d.drop.end.here[1] === "dropped!" && d.drop.end.texts.length === 1;
rows["drop on rich text: on the page once"] = d["drop on rich text"].end.other.endsWith("dropped") && d["drop on rich text"].end.texts.length === 1;
rows["autofill: the field without focus, once"] = d.autofill.end.page[1] === "a@b.test" && d.autofill.end.here[1] === "a@b.test" && d.autofill.end.page[0] === "ab" && d.autofill.end.texts.length === 1;
rows["no field: once each"] = d["a key on the page"].end.other.endsWith("😀你k") && !d["a key on the page"].end.other.endsWith("😀😀你k");
rows["no error"] = !errors.length;
check("text without a key", rows, { d, errors });
