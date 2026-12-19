import { describe, expect, it, vi } from "vitest";
import { createLivePlayer, type LivePlayer } from "../src/live";
import { installBlobUrlMocks, makeFrame } from "./helpers";

// Resizing the viewer's window is the page's viewport changing: the replica reflows at its new
// size at once, as a browser does, and the page's own layout follows. It used to show the old
// layout scaled to fit (text shrank) until the page answered, about 0.8 s later.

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

describe("live: resize", () => {
  it("the replica takes the viewer's new size at once (reflowed, not the old layout scaled)", async () => {
    const blobMock = installBlobUrlMocks();
    vi.stubGlobal("WebSocket", FakeSocket);
    const observers: Array<() => void> = [];
    vi.stubGlobal("ResizeObserver", class {
      constructor(cb: () => void) {
        observers.push(cb);
      }
      observe(): void {}
      disconnect(): void {}
    });
    let size = { w: 1280, h: 800 };
    const mount = document.createElement("div");
    document.body.appendChild(mount);
    mount.getBoundingClientRect = () => ({ width: size.w, height: size.h, left: 0, top: 0, right: size.w, bottom: size.h, x: 0, y: 0, toJSON() {} }) as DOMRect;
    const opening = createLivePlayer(mount, { src: "ws://test", cache: false, fit: "contain" });
    await tick(5);
    const ws = FakeSocket.last!;
    ws.push(frame(0x01, 0, { v: 1, serverTime: Date.now(), seqHead: 1, t0: Date.now(), clientId: 1, canControl: true, meta: null }));
    ws.push(frame(0x02, 1, page(0, 0, [field], { vp: { w: 1280, h: 800, dpr: 1 } })));
    const player = await opening;
    ws.push(frame(0x22, 1, { you: true, holder: 1 }));
    await tick();
    const iframe = (): HTMLIFrameElement => mount.querySelector("iframe:last-of-type")!;
    expect(iframe().style.width).toBe("1280px");
    // The window shrinks: every observer of it runs (the player's fit, the live viewport).
    size = { w: 1000, h: 700 };
    for (const cb of observers) cb();
    expect([iframe().style.width, iframe().style.height]).toEqual(["1000px", "700px"]);
    expect(player.meta().viewport).toMatchObject({ w: 1000, h: 700 });
    // The page follows (VIEWPORT after the debounce), and its viewport event changes nothing more.
    await tick(260);
    const vp = ws.sent.filter((b) => b[0] === 0x25).map((b) => JSON.parse(new TextDecoder().decode(b.subarray(5))));
    expect(vp.at(-1)).toEqual({ w: 1000, h: 700 });
    ws.push(frame(0x03, 2, [[100, "vp", { epoch: 0, w: 1000, h: 700, dpr: 1 }]]));
    await tick();
    expect([iframe().style.width, iframe().style.height]).toEqual(["1000px", "700px"]);
    player.destroy();
    mount.remove();
    blobMock.restore();
    vi.unstubAllGlobals();
  });
});
