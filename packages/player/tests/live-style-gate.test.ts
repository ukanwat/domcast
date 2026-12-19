import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createLivePlayer } from "../src/live";
import { installBlobUrlMocks, makeFrame } from "./helpers";

// A new page is shown once its stylesheets are here (render-blocking, as in a browser), with no
// time limit: a large stylesheet on a slow link keeps the page hidden until it lands, never
// shows it unstyled.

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

const frame = (type: number, seq: number, payload: Uint8Array): Uint8Array => {
  const out = new Uint8Array(5 + payload.length);
  out[0] = type;
  new DataView(out.buffer).setUint32(1, seq, true);
  out.set(payload, 5);
  return out;
};
const json = (v: unknown): Uint8Array => new TextEncoder().encode(JSON.stringify(v));
const assetChunk = (hash: string, mime: string, total: number, off: number, data: Uint8Array): Uint8Array => {
  const head = json({ hash, mime, off, total });
  const p = new Uint8Array(4 + head.length + data.length);
  new DataView(p.buffer).setUint32(0, head.length, true);
  p.set(head, 4);
  p.set(data, 4 + head.length);
  return frame(0x04, 0, p);
};
const tick = (ms: number): Promise<void> => new Promise((r) => setTimeout(r, ms));

describe("live: stylesheets are render-blocking", () => {
  let blobMock: ReturnType<typeof installBlobUrlMocks>;
  let mount: HTMLElement;
  beforeEach(() => {
    blobMock = installBlobUrlMocks();
    vi.stubGlobal("WebSocket", FakeSocket);
    mount = document.createElement("div");
    document.body.appendChild(mount);
  });
  afterEach(() => {
    mount.remove();
    blobMock.restore();
    vi.unstubAllGlobals();
  });

  it("a page with a large stylesheet on a 100 KB/s link shows no unstyled frame, with no time limit", async () => {
    const hash = "00000000000000c5";
    // 400 KB of CSS: 4 s at 100 KB/s, past any 3 s ceiling.
    const css = new TextEncoder().encode(`h1{color:rgb(200, 0, 0)}/*${"x".repeat(400 * 1024)}*/`);
    const kf = [0, "kf", {
      epoch: 0,
      frame: makeFrame({
        sheets: [],
        tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [
          [3, "head", {}, [[10, "style", {}, [[11, "#t", `dcast://a/${hash}`]]]]],
          [4, "body", {}, [[6, "h1", { id: "title" }, [[7, "#t", "Styled"]]]]],
        ]]]],
      }),
    }];

    const opening = createLivePlayer(mount, { src: "ws://test", cache: false });
    await tick(5);
    const ws = FakeSocket.last!;
    ws.push(frame(0x01, 0, json({ v: 1, serverTime: Date.now(), seqHead: 1, t0: Date.now(), clientId: 1, canControl: false, meta: null })));
    ws.push(frame(0x02, 1, json(kf)));
    const player = await opening;

    const iframe = mount.querySelector("iframe")!;
    const shown = (): boolean => mount.style.visibility !== "hidden" && iframe.style.visibility !== "hidden";
    const styleText = (): string => iframe.contentDocument!.querySelector("style:not([data-dc-base])")?.textContent ?? "";
    // Every animation frame while the stylesheet trickles in: shown means styled.
    let frames = 0;
    let unstyled = 0;
    let watching = true;
    const watch = (): void => {
      if (!watching) return;
      frames++;
      if (shown() && iframe.contentDocument?.getElementById("title") && !styleText().includes("h1{color")) unstyled++;
      requestAnimationFrame(watch);
    };
    requestAnimationFrame(watch);
    const hasPage = (): boolean => !!iframe.contentDocument?.getElementById("title");
    expect(shown() && hasPage()).toBe(false);
    // WANT asks for the stylesheet first.
    await tick(40);
    const want = ws.sent.filter((b) => b[0] === 0x12).map((b) => JSON.parse(new TextDecoder().decode(b.subarray(5))).want);
    expect(want[0]?.[0]).toBe(hash);

    // 100 KB/s: 2 KB every 20 ms.
    const started = performance.now();
    for (let off = 0; off < css.length; off += 2048) {
      ws.push(assetChunk(hash, "text/css", css.length, off, css.subarray(off, off + 2048)));
      await tick(20);
      if (off + 2048 < css.length) expect(shown() && hasPage()).toBe(false);
    }
    const took = performance.now() - started;
    await tick(60);
    watching = false;
    expect(took).toBeGreaterThan(3000);
    expect(shown()).toBe(true);
    expect(styleText()).toContain("h1{color:rgb(200, 0, 0)}");
    expect(frames).toBeGreaterThan(50);
    expect(unstyled).toBe(0);
    player.destroy();
  }, 20000);

  it("a frame held for its stylesheet is dropped when a newer keyframe arrives (the old page's load is abandoned)", async () => {
    const hash = "00000000000000e7";
    const page = (epoch: number, title: string, head: unknown[]) => [0, "kf", {
      epoch,
      frame: makeFrame({
        sheets: [],
        tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [
          [3, "head", {}, head],
          [4, "body", {}, [[6, "h1", { id: "title" }, [[7, "#t", title]]]]],
        ]]]],
      }),
    }];
    const opening = createLivePlayer(mount, { src: "ws://test", cache: false });
    await tick(5);
    const ws = FakeSocket.last!;
    ws.push(frame(0x01, 0, json({ v: 1, serverTime: Date.now(), seqHead: 1, t0: Date.now(), clientId: 1, canControl: false, meta: null })));
    // The old page: held for a stylesheet that is not coming soon.
    ws.push(frame(0x02, 1, json(page(0, "Old", [[10, "style", {}, [[11, "#t", `dcast://a/${hash}`]]]]))));
    await tick(50);
    // A navigation: the new document's keyframe, with nothing to wait for.
    ws.push(frame(0x02, 2, json(page(1, "New", []))));
    const player = await opening;
    const iframe = mount.querySelector("iframe")!;
    await tick(60);
    expect(iframe.contentDocument!.getElementById("title")?.textContent).toBe("New");
    expect(mount.style.visibility !== "hidden" && iframe.style.visibility !== "hidden").toBe(true);
    // The old page's stylesheet landing later changes nothing.
    ws.push(assetChunk(hash, "text/css", 9, 0, new TextEncoder().encode("h1{a:b}  ")));
    await tick(40);
    expect(iframe.contentDocument!.getElementById("title")?.textContent).toBe("New");
    player.destroy();
  });

  it("a stylesheet the server cannot supply never blocks the page: it shows without it", async () => {
    const hash = "00000000000000d6";
    const kf = [0, "kf", {
      epoch: 0,
      frame: makeFrame({
        sheets: [],
        tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [
          [3, "head", {}, [[10, "style", {}, [[11, "#t", `dcast://a/${hash}`]]]]],
          [4, "body", {}, [[6, "h1", { id: "title" }, [[7, "#t", "Shown"]]]]],
        ]]]],
      }),
    }];
    const opening = createLivePlayer(mount, { src: "ws://test", cache: false });
    await tick(5);
    const ws = FakeSocket.last!;
    ws.push(frame(0x01, 0, json({ v: 1, serverTime: Date.now(), seqHead: 1, t0: Date.now(), clientId: 1, canControl: false, meta: null })));
    ws.push(frame(0x02, 1, json(kf)));
    // The server: that asset cannot be supplied. (Until then the page's frame is held.)
    await tick(100);
    ws.push(frame(0x14, 1, json({ missing: [hash] })));
    const player = await opening;
    const iframe = mount.querySelector("iframe")!;
    const shown = (): boolean => mount.style.visibility !== "hidden" && iframe.style.visibility !== "hidden";
    await tick(40);
    expect(shown()).toBe(true);
    expect(iframe.contentDocument!.getElementById("title")?.textContent).toBe("Shown");
    expect(iframe.contentDocument!.querySelector("style:not([data-dc-base])")?.textContent ?? "").toBe("");
    player.destroy();
  });
});
