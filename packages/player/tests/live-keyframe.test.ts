import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createLivePlayer, type LivePlayer } from "../src/live";
import { gzipSync } from "node:zlib";
import { installBlobUrlMocks, makeFrame } from "./helpers";

// A keyframe of the document the viewer already shows (the engine's periodic refresh, or a
// slow viewer's catch-up) patches the replica in place: a node with the same id stays the same
// DOM node, so the focused field, its caret and what the viewer typed survive. Only a new
// document is rebuilt.

class FakeSocket {
  static last: FakeSocket | null = null;
  readyState = 0;
  binaryType = "";
  sent: Uint8Array[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((m: { data: ArrayBuffer }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  constructor() {
    FakeSocket.last = this;
    setTimeout(() => {
      this.readyState = 1;
      this.onopen?.();
    }, 0);
  }
  send(b: Uint8Array): void {
    this.sent.push(b);
  }
  close(): void {}
  push(frame: Uint8Array): void {
    this.onmessage?.({ data: frame.buffer.slice(frame.byteOffset, frame.byteOffset + frame.byteLength) as ArrayBuffer });
  }
}

const frame = (type: number, seq: number, payload: unknown): Uint8Array => {
  const body = new TextEncoder().encode(JSON.stringify(payload));
  const out = new Uint8Array(5 + body.length);
  out[0] = type;
  new DataView(out.buffer).setUint32(1, seq, true);
  out.set(body, 5);
  return out;
};
const tick = (ms = 10): Promise<void> => new Promise((r) => setTimeout(r, ms));
type N = unknown[];
const page = (epoch: number, t: number, body: N[], extra: Record<string, unknown> = {}) =>
  [t, "kf", { epoch, frame: { ...makeFrame({ sheets: [], tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, body]]]]] }), url: "https://a.test/", ...extra } }];
const field: N = [5, "input", { type: "text", name: "q" }, []];

describe("live: a keyframe of the same document", () => {
  let blobMock: ReturnType<typeof installBlobUrlMocks>;
  let mount: HTMLElement;
  let ws: FakeSocket;
  let player: LivePlayer;
  const rd = (): Document => mount.querySelector("iframe")!.contentDocument!;

  beforeEach(async () => {
    blobMock = installBlobUrlMocks();
    vi.stubGlobal("WebSocket", FakeSocket);
    mount = document.createElement("div");
    document.body.appendChild(mount);
    const opening = createLivePlayer(mount, { src: "ws://test", cache: false });
    await tick(5);
    ws = FakeSocket.last!;
    ws.push(frame(0x01, 0, { v: 1, serverTime: Date.now(), seqHead: 1, t0: Date.now(), clientId: 1, canControl: true, meta: null }));
    ws.push(frame(0x02, 1, page(0, 0, [field, [6, "p", { class: "a" }, [[7, "#t", "one"]]]])));
    player = await opening;
    ws.push(frame(0x22, 1, { you: true, holder: 1 }));
    await tick();
  });
  afterEach(() => {
    player.destroy();
    mount.remove();
    blobMock.restore();
    vi.unstubAllGlobals();
  });

  it("patches nodes in place: the focused field, its value and caret survive", async () => {
    const input = rd().querySelector("input")!;
    input.focus();
    input.value = "ab";
    input.setSelectionRange(1, 1);
    const p = rd().querySelector("p")!;
    // Mutations since, then the refresh: text and class changed, a node added, one removed.
    ws.push(frame(0x03, 2, [[10, "mut", { epoch: 0, add: [{ p: 4, prev: 6, n: [8, "span", {}, [[9, "#t", "x"]]] }] }]]));
    await tick();
    ws.push(frame(0x02, 3, page(0, 5000, [field, [6, "p", { class: "b" }, [[7, "#t", "two"]]], [11, "b", {}, []]], { inputs: [{ id: 5, val: "ab" }] })));
    await tick();
    expect(rd().querySelector("input")).toBe(input);
    expect(rd().activeElement).toBe(input);
    expect([input.value, input.selectionStart]).toEqual(["ab", 1]);
    expect(rd().querySelector("p")).toBe(p);
    expect(p.className).toBe("b");
    expect(p.textContent).toBe("two");
    expect(rd().querySelector("span")).toBeNull();
    expect([...rd().body.children].map((e) => e.localName)).toEqual(["input", "p", "b"]);
  });

  it("a page that edits its stylesheets rule by rule (a banner) is still patched; the sheets' text is replaced", async () => {
    ws.push(frame(0x02, 2, page(0, 100, [field], { sheets: [{ id: 1, css: "p { color: red; }" }] })));
    await tick();
    const input = rd().querySelector("input")!;
    ws.push(frame(0x03, 3, [[200, "css", { epoch: 0, op: "insert", sheetId: 1, idx: 0, rule: "b { color: blue; }" }]]));
    await tick();
    ws.push(frame(0x02, 4, page(0, 5000, [field], { sheets: [{ id: 1, css: "b { color: blue; }\np { color: green; }" }, { id: 2, css: "i { color: red; }" }] })));
    await tick();
    expect(rd().querySelector("input")).toBe(input);
    const css = [...rd().querySelectorAll("style")].map((e) => e.textContent).join("\n");
    expect(css).toContain("green");
    expect(css).toContain("i { color: red; }");
  });

  it("a gzip frame inflates within the files' bound: a bomb is dropped, a normal frame applies", async () => {
    const gz = (type: number, seq: number, payload: unknown): Uint8Array => {
      const body = gzipSync(JSON.stringify(payload));
      const out = new Uint8Array(5 + body.length);
      out[0] = type;
      new DataView(out.buffer).setUint32(1, seq, true);
      out.set(body, 5);
      return out;
    };
    // 20 MB of one repeated text: far beyond 64× its compressed size (unbounded, it would apply).
    ws.push(gz(0x03, 2, [[100, "mut", { epoch: 0, txt: [[7, "x".repeat(20_000_000)]] }]]));
    await tick(200);
    expect(rd().querySelector("p")!.textContent).toBe("one");
    ws.push(gz(0x03, 3, [[200, "mut", { epoch: 0, txt: [[7, "two"]] }]]));
    await tick(50);
    expect(rd().querySelector("p")!.textContent).toBe("two");
  });

  it("a <style> whose text becomes an asset still on the way keeps its text until it lands", async () => {
    ws.push(frame(0x02, 2, page(0, 100, [[20, "style", {}, [[21, "#t", "p { color: red; }"]]], field])));
    await tick();
    const style = rd().querySelector("body style")!;
    expect(style.textContent).toContain("red");
    ws.push(frame(0x03, 3, [[200, "mut", { epoch: 0, txt: [[21, "dcast://a/00000000000000ab"]] }]]));
    await tick();
    expect(style.textContent).toContain("red");
    const css = new TextEncoder().encode("p { color: green; }");
    const head = new TextEncoder().encode(JSON.stringify({ hash: "00000000000000ab", mime: "text/css", off: 0, total: css.length }));
    const a = new Uint8Array(5 + 4 + head.length + css.length);
    a[0] = 0x04;
    new DataView(a.buffer).setUint32(5, head.length, true);
    a.set(head, 9);
    a.set(css, 9 + head.length);
    ws.push(a);
    await tick(50);
    expect(style.textContent).toContain("green");
  });

  /** The inputs the viewer sent (INPUT frames), flattened. */
  const sentInputs = (): Array<Record<string, unknown>> =>
    ws.sent.filter((b) => b[0] === 0x20).flatMap((b) => JSON.parse(new TextDecoder().decode(b.subarray(5))).in);
  const opt = (id: number, v: string, label: string, attrs: Record<string, string> = {}): N => [id, "option", { value: v, ...attrs }, [[id + 1, "#t", label]]];

  it("a <select> opens the viewer's own picker; the choice goes to the page and rolls back if the page refuses it", async () => {
    ws.push(frame(0x02, 2, page(0, 100, [[30, "select", { name: "s" }, [opt(31, "a", "A"), opt(33, "b", "B")]], [40, "select", { multiple: "" }, [opt(41, "x", "X")]]], { inputs: [{ id: 30, sel: 0 }] })));
    await tick();
    const [sel, multi] = [...rd().querySelectorAll("select")];
    const before = sentInputs().length;
    const down = new MouseEvent("mousedown", { bubbles: true, cancelable: true, composed: true, buttons: 1 });
    sel.dispatchEvent(down);
    expect(down.defaultPrevented).toBe(false); // the native picker opens
    // The press goes to the page too (with its release: the viewer's picker may take the
    // release), aimed at the select: focus follows it, so keys reach the page's select. (The
    // server closes the page's own, invisible, picker.)
    expect(sentInputs().slice(before).filter((i) => i.k === "mouse").map((i) => [i.t, i.buttons])).toEqual([["mousePressed", 1], ["mouseReleased", 0]]);
    const key = new KeyboardEvent("keydown", { key: "ArrowDown", code: "ArrowDown", keyCode: 40, bubbles: true, cancelable: true, composed: true });
    sel.dispatchEvent(key);
    expect(key.defaultPrevented).toBe(true);
    expect(sentInputs().at(-1)).toMatchObject({ k: "key", key: "ArrowDown" });
    sel.selectedIndex = 1;
    sel.dispatchEvent(new Event("change", { bubbles: true }));
    const choice = sentInputs().find((i) => i.k === "choice")!;
    expect(choice).toMatchObject({ k: "choice", id: 30, i: 1, v: "b", label: "B" });
    // A frame from before the page applied it does not undo the prediction.
    ws.push(frame(0x03, 3, [[200, "inp", { epoch: 0, id: 30, sel: 0 }]]));
    await tick();
    expect(sel.selectedIndex).toBe(1);
    // Acked while the page still shows option 0 (it refused: its list changed): rolled back.
    const s = JSON.parse(new TextDecoder().decode(ws.sent.filter((b) => b[0] === 0x20).at(-1)!.subarray(5))).s;
    ws.push(frame(0x27, 3, { s, seq: null }));
    await tick();
    expect(sel.selectedIndex).toBe(0);
    // A list box (multiple / size > 1) is part of the page: a plain press, no picker path.
    const press = new MouseEvent("mousedown", { bubbles: true, cancelable: true, composed: true, buttons: 1 });
    multi.dispatchEvent(press);
    expect(press.defaultPrevented).toBe(true);
    expect(sentInputs().some((i) => i.k === "mouse" && i.t === "mousePressed")).toBe(true);
  });

  it("a colour or date input's picker is the viewer's; the value chosen goes to the page", async () => {
    ws.push(frame(0x02, 2, page(0, 100, [[30, "input", { type: "date" }, []], [31, "input", { type: "color" }, []], [32, "input", { type: "text", list: "dl" }, []]])));
    await tick();
    const [date, color, text] = [...rd().querySelectorAll("input")];
    const before = sentInputs().length;
    const down = new MouseEvent("mousedown", { bubbles: true, cancelable: true, composed: true, buttons: 1 });
    date.dispatchEvent(down);
    expect(down.defaultPrevented).toBe(false); // the viewer's own calendar opens
    expect(sentInputs().slice(before).filter((i) => i.k === "mouse").map((i) => i.t)).toEqual(["mousePressed", "mouseReleased"]);
    date.value = "2026-12-23";
    date.dispatchEvent(new Event("change", { bubbles: true }));
    expect(sentInputs().at(-1)).toEqual({ k: "value", id: 30, v: "2026-12-23" });
    color.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true, composed: true, buttons: 1 }));
    color.value = "#ff0000";
    color.dispatchEvent(new Event("change", { bubbles: true }));
    expect(sentInputs().at(-1)).toEqual({ k: "value", id: 31, v: "#ff0000" });
    // A <datalist> suggestion chosen in the viewer's list: the page gets the text (no key typed it).
    text.focus();
    text.dispatchEvent(new InputEvent("beforeinput", { bubbles: true, cancelable: true, composed: true, inputType: "insertReplacementText" }));
    text.value = "banana";
    text.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertReplacementText" }));
    expect(sentInputs().at(-1)).toEqual({ k: "text", text: "banana" });
    expect(sentInputs().filter((i) => i.k === "text").length).toBe(1);
  });

  it("the page's JS dialog is drawn by the viewer; the answer goes to the page", async () => {
    ws.push(frame(0x29, 2, { dialog: { type: "prompt", message: "Name?", default: "x", url: "https://a.test/" } }));
    await tick();
    const veil = mount.querySelector("[data-dc-dialog]") as HTMLElement;
    expect(veil?.textContent).toContain("Name?");
    const input = veil.querySelector("input")!;
    expect(input.value).toBe("x");
    input.value = "bob";
    [...veil.querySelectorAll("button")].find((b) => b.textContent === "OK")!.click();
    expect(sentInputs().at(-1)).toEqual({ k: "dialog", accept: true, text: "bob" });
    expect(mount.querySelector("[data-dc-dialog]")).toBeNull();
    // A confirm, closed by the page (answered elsewhere): the viewer's copy goes too.
    ws.push(frame(0x29, 3, { dialog: { type: "confirm", message: "Sure?" } }));
    await tick();
    expect([...mount.querySelectorAll("[data-dc-dialog] button")].map((b) => b.textContent)).toEqual(["Cancel", "OK"]);
    ws.push(frame(0x29, 4, { dialog: null }));
    await tick();
    expect(mount.querySelector("[data-dc-dialog]")).toBeNull();
  });

  it("an add under the document itself (another document's content in this epoch) is not applied", async () => {
    const html = rd().documentElement;
    ws.push(frame(0x03, 2, [[100, "mut", { epoch: 0, add: [{ p: 0, n: [50, "head", {}, []] }, { p: 0, prev: 50, n: [51, "#t", "\n"] }] }]]));
    await tick();
    expect(rd().documentElement).toBe(html);
    expect(rd().querySelector("input")).not.toBeNull();
  });

  it("a new document is rebuilt", async () => {
    const input = rd().querySelector("input")!;
    ws.push(frame(0x02, 2, page(1, 5000, [field])));
    await tick();
    expect(rd().querySelector("input")).not.toBe(input);
  });

  it("what events cannot say (another viewport) rebuilds, and the next refresh patches again", async () => {
    const input = rd().querySelector("input")!;
    ws.push(frame(0x02, 2, page(0, 5000, [field], { vp: { w: 1000, h: 700, dpr: 1 } })));
    await tick();
    const rebuilt = rd().querySelector("input")!;
    expect(rebuilt).not.toBe(input);
    ws.push(frame(0x02, 3, page(0, 9000, [field, [12, "i", {}, []]], { vp: { w: 1000, h: 700, dpr: 1 } })));
    await tick();
    expect(rd().querySelector("input")).toBe(rebuilt);
    expect(rd().querySelector("i")).not.toBeNull();
  });

  it("the viewer's own pointer is :hover and :active at once, on the element and its ancestors", async () => {
    // The same state a recorded pointer sets: tokens of data-dc-s, never a class.
    const has = (e: Element, t: string) => (e.getAttribute("data-dc-s") || "").split(" ").includes(t);
    const p = rd().querySelector("p")!;
    p.dispatchEvent(new MouseEvent("mousemove", { bubbles: true, composed: true, clientX: 5, clientY: 5 }));
    expect([p, rd().body, rd().documentElement].map((e) => has(e, "hover"))).toEqual([true, true, true]);
    expect(has(rd().querySelector("input")!, "hover")).toBe(false);
    p.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, composed: true, buttons: 1 }));
    expect(has(p, "active")).toBe(true);
    p.dispatchEvent(new MouseEvent("mouseup", { bubbles: true, composed: true }));
    expect(has(p, "active")).toBe(false);
    rd().documentElement.dispatchEvent(new MouseEvent("mouseout", { bubbles: true, relatedTarget: null }));
    expect(has(p, "hover")).toBe(false);
    expect([...p.classList].some((c) => c.startsWith("dc-"))).toBe(false);
  });
});
