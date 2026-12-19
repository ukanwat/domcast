import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import recorded from "./fixtures/live-scroll-wheel.json";
import { createLivePlayer, type LivePlayer } from "../src/live";
import { installBlobUrlMocks, makeFrame } from "./helpers";

// Scrolling in a live viewer is local-first: the replica's scroller moves natively under the
// user's wheel, and the page's scroll frames never pull it back while the user scrolls or until
// the page has acked the user's last wheel input. Replayed here: wheel streams recorded from a
// real viewer (Daytona Frankfurt -> India, ~160 ms RTT) with the page's frames and ACKs in the
// order they arrived. jsdom has no scrolling, so the browser's part is simulated: a wheel event
// that is not cancelled scrolls the document by its delta and fires `scroll`; `scrollend` comes
// when the gesture is over.

type Step = ["in", number] | ["ack", number, number | null] | ["frame", number | null];
const streams = recorded as unknown as Record<string, { source: string; steps: Step[] }>;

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
const page = (y: number) => [
  0,
  "kf",
  { epoch: 0, frame: { ...makeFrame({ sheets: [], tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, [[5, "p", {}, [[6, "#t", "text"]]]]]]]]] }), scroll: [0, y] } },
];

describe("live: wheel scrolling is local-first", () => {
  let blobMock: ReturnType<typeof installBlobUrlMocks>;
  let mount: HTMLElement;
  let ws: FakeSocket;
  let player: LivePlayer;
  let seq = 1;
  let t = 0;
  let epoch = 0;
  const rd = (): Document => [...mount.querySelectorAll("iframe")].pop()!.contentDocument!;
  const root = (): HTMLElement => rd().documentElement;

  /** The browser's scrolling, for the replica's current document (jsdom lays nothing out). A new
   *  document is built in a new iframe: its window needs this too. */
  const browserScrolling = (): void => {
    const win = rd().defaultView as Window & typeof globalThis;
    const at = new WeakMap<Element, [number, number]>();
    const get = (el: Element): [number, number] => at.get(el) ?? [0, 0];
    Object.defineProperty(win.Element.prototype, "scrollTop", { configurable: true, get() { return get(this)[1]; }, set(v: number) { at.set(this, [get(this)[0], Math.max(0, v)]); } });
    Object.defineProperty(win.Element.prototype, "scrollLeft", { configurable: true, get() { return get(this)[0]; }, set(v: number) { at.set(this, [Math.max(0, v), get(this)[1]]); } });
    win.Element.prototype.scrollTo = function (this: Element, o?: ScrollToOptions | number) {
      if (typeof o === "object") at.set(this, [Math.max(0, o.left ?? get(this)[0]), Math.max(0, o.top ?? get(this)[1])]);
    } as Element["scrollTo"];
    Object.defineProperty(win.Document.prototype, "scrollingElement", { configurable: true, get() { return this.documentElement; } });
    if (!("onscrollend" in win)) Object.defineProperty(win, "onscrollend", { configurable: true, value: null, writable: true });
  };

  beforeEach(async () => {
    blobMock = installBlobUrlMocks();
    vi.stubGlobal("WebSocket", FakeSocket);
    mount = document.createElement("div");
    document.body.appendChild(mount);
    const opening = createLivePlayer(mount, { src: "ws://test", cache: false });
    await tick(5);
    ws = FakeSocket.last!;
    seq = 1;
    t = 0;
    epoch = 0;
    ws.push(frame(0x01, 0, { v: 1, serverTime: Date.now(), seqHead: 1, t0: Date.now(), clientId: 1, canControl: true, meta: null }));
    ws.push(frame(0x02, 1, page(0)));
    player = await opening;
    ws.push(frame(0x22, 1, { you: true, holder: 1 }));
    await tick();
    browserScrolling();
  });
  afterEach(() => {
    player.destroy();
    mount.remove();
    blobMock.restore();
    vi.unstubAllGlobals();
  });

  /** The user's wheel: the browser scrolls the document unless the event was cancelled. */
  const wheel = (dy: number): void => {
    const win = rd().defaultView as Window & typeof globalThis;
    const e = new win.WheelEvent("wheel", { deltaY: dy, clientX: 100, clientY: 100, bubbles: true, cancelable: true });
    if (rd().body.dispatchEvent(e)) {
      root().scrollTop += dy;
      rd().dispatchEvent(new win.Event("scroll", { bubbles: true }));
    }
  };
  const scrollend = (): void => {
    rd().dispatchEvent(new (rd().defaultView as Window & typeof globalThis).Event("scrollend", { bubbles: true }));
  };
  const scrFrame = (y: number | null): Uint8Array => frame(0x03, ++seq, y === null ? [] : [[++t, "scr", { epoch, id: 0, x: 0, y }]]);
  /** The seqs of the wheel inputs the viewer sent, in order. */
  const inputSeqs = (): number[] =>
    ws.sent
      .filter((b) => b[0] === 0x20)
      .map((b) => JSON.parse(new TextDecoder().decode(b.subarray(5))) as { s: number; in: Array<{ k: string }> })
      .filter((m) => m.in.some((i) => i.k === "wheel"))
      .map((m) => m.s);

  for (const [name, { source, steps }] of Object.entries(streams)) {
    it(`never moves against the gesture, and ends at the page's offset (${name}: ${source})`, async () => {
      const shown: Array<{ step: string; y: number; dir: number }> = [];
      let dir = 0;
      for (const st of steps) {
        if (st[0] === "in") {
          wheel(st[1]);
          if (st[1]) dir = Math.sign(st[1]);
          await tick(25); // one input per wheel event (the viewer's per-frame flush)
        } else {
          if (st[0] === "ack") ws.push(frame(0x27, seq, { s: inputSeqs()[st[1] - 1], seq: seq + 1 }));
          ws.push(scrFrame(st[0] === "ack" ? st[2] : st[1]));
          await tick(5); // the frame, its settle, and anything it schedules
        }
        shown.push({ step: st.join(" "), y: root().scrollTop, dir });
      }
      const back = shown.filter((s, i) => i > 0 && (s.y - shown[i - 1].y) * s.dir < -0.5);
      expect(back, "moves against the gesture").toEqual([]);
      // Every input was acked and the gesture ended: the replica shows the page's offset.
      scrollend();
      await tick();
      const last = [...steps].reverse().find((s): s is ["ack", number, number] => s[0] === "ack" && s[2] !== null)!;
      expect(root().scrollTop).toBe(last[2]);
    });
  }

  it("a wheel over an embedded frame is sent, and holds the scroller it chains to", async () => {
    // MDN's live examples: an <iframe> (inside a shadow root there) that the page scrolls under a
    // still pointer. Its document is the replica's too; its wheel scrolls the page.
    const nested = { url: "https://example.test/frame", title: "", vp: { w: 300, h: 150, dpr: 1 }, scroll: [0, 0], sheets: [], tree: [20, "#doc", {}, [[21, "html", {}, [[22, "head", {}, []], [23, "body", {}, [[24, "p", {}, [[25, "#t", "example"]]]]]]]]] };
    const kf = page(0) as [number, string, { epoch: number; frame: { tree: unknown[] } }];
    kf[2].epoch = epoch = 1;
    (kf[2].frame.tree[3] as unknown[][])[1][3] = [[3, "head", {}, []], [4, "body", {}, [[10, "iframe", { id: "ex" }, [[11, "#f", nested]]]]]];
    ws.push(frame(0x02, ++seq, kf));
    await tick(20);
    browserScrolling();
    const sub = (rd().getElementById("ex") as HTMLIFrameElement).contentDocument!;
    expect(sub.body.textContent).toBe("example");
    const win = sub.defaultView as Window & typeof globalThis;
    const e = new win.WheelEvent("wheel", { deltaY: 120, clientX: 30, clientY: 40, bubbles: true, cancelable: true });
    if (sub.body.dispatchEvent(e)) {
      root().scrollTop += 120;
      rd().dispatchEvent(new (rd().defaultView as Window & typeof globalThis).Event("scroll", { bubbles: true }));
    }
    await tick(25);
    const sentWheel = ws.sent
      .filter((b) => b[0] === 0x20)
      .map((b) => JSON.parse(new TextDecoder().decode(b.subarray(5))) as { s: number; in: Array<{ k: string; dy?: number }> })
      .find((m) => m.in.some((i) => i.k === "wheel"));
    expect(sentWheel?.in.find((i) => i.k === "wheel")?.dy).toBe(120);
    // The page's frame from before it handled the wheel does not pull the page back...
    ws.push(scrFrame(0));
    await tick();
    expect(root().scrollTop).toBe(120);
    // ...and its acked offset is the replica's once the scroll ends.
    ws.push(frame(0x27, seq, { s: sentWheel!.s, seq: seq + 1 }));
    ws.push(scrFrame(120));
    await tick();
    scrollend();
    await tick();
    expect(root().scrollTop).toBe(120);
    expect(player.predictionStats().scrolls).toMatchObject({ made: 1, checked: 1, corrected: 0 });
  });

  it("a scrollbar drag (native scroll, no wheel) is sent as the scroller's offset and held", async () => {
    const win = rd().defaultView as Window & typeof globalThis;
    // The browser drags the replica's scrollbar: scroll events, no wheel.
    for (const y of [40, 120, 300]) {
      root().scrollTop = y;
      rd().dispatchEvent(new win.Event("scroll", { bubbles: true }));
      await tick(25);
    }
    const sent = ws.sent
      .filter((b) => b[0] === 0x20)
      .map((b) => JSON.parse(new TextDecoder().decode(b.subarray(5))) as { s: number; in: Array<{ k: string; id?: number; y?: number }> })
      .filter((m) => m.in.some((i) => i.k === "scroll"));
    expect(sent.map((m) => m.in.find((i) => i.k === "scroll"))).toEqual([{ k: "scroll", id: 0, x: 0, y: 40 }, { k: "scroll", id: 0, x: 0, y: 120 }, { k: "scroll", id: 0, x: 0, y: 300 }]);
    // A frame from before the page applied the last one does not pull the replica back.
    ws.push(frame(0x27, seq, { s: sent[0].s, seq: seq + 1 }));
    ws.push(scrFrame(40));
    await tick();
    expect(root().scrollTop).toBe(300);
    ws.push(frame(0x27, seq, { s: sent[2].s, seq: seq + 1 }));
    ws.push(scrFrame(300));
    await tick();
    scrollend();
    await tick();
    expect(root().scrollTop).toBe(300);
    // The page's own scrolls are not echoed back to it.
    const before = ws.sent.length;
    ws.push(scrFrame(500));
    await tick();
    rd().dispatchEvent(new win.Event("scroll", { bubbles: true }));
    await tick(25);
    expect(root().scrollTop).toBe(500);
    expect(ws.sent.slice(before).filter((b) => b[0] === 0x20)).toEqual([]);
  });

  it("a page-initiated scroll applies when the user is not scrolling", async () => {
    ws.push(scrFrame(777));
    await tick();
    expect(root().scrollTop).toBe(777);
  });

  it("a page-initiated scroll during the gesture waits for the ack, then wins", async () => {
    wheel(100);
    await tick(25);
    // The page scrolled itself (an anchor, scrollTo) before handling the wheel: not shown yet.
    ws.push(scrFrame(50));
    await tick();
    expect(root().scrollTop).toBe(100);
    // The ack for the wheel names the page's offset after it: the replica takes it.
    ws.push(frame(0x27, seq, { s: inputSeqs()[0], seq: seq + 1 }));
    ws.push(scrFrame(150));
    await tick();
    scrollend();
    await tick();
    expect(root().scrollTop).toBe(150);
    expect(player.predictionStats().scrolls).toMatchObject({ made: 1, checked: 1, corrected: 1 });
  });
});
