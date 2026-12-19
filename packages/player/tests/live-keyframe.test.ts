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
    const p = rd().querySelector("p")!;
    p.dispatchEvent(new MouseEvent("mousemove", { bubbles: true, composed: true, clientX: 5, clientY: 5 }));
    expect([p, rd().body, rd().documentElement].map((e) => e.classList.contains("dc-hover"))).toEqual([true, true, true]);
    expect(rd().querySelector("input")!.classList.contains("dc-hover")).toBe(false);
    p.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, composed: true, buttons: 1 }));
    expect(p.classList.contains("dc-active")).toBe(true);
    p.dispatchEvent(new MouseEvent("mouseup", { bubbles: true, composed: true }));
    expect(p.classList.contains("dc-active")).toBe(false);
    rd().documentElement.dispatchEvent(new MouseEvent("mouseout", { bubbles: true, relatedTarget: null }));
    expect(p.classList.contains("dc-hover")).toBe(false);
  });
});
