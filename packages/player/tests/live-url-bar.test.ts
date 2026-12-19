import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createLivePlayer, type LivePlayer } from "../src/live";
import { installBlobUrlMocks, makeFrame } from "./helpers";

// The address bar shows the typed URL from Enter, loading, until the remote commits a
// navigation that started after it. An older state (the old page's pushState, a commit published
// before the navigation ran) never takes the bar back.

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
const page = (url: string, epoch: number) =>
  [0, "kf", { epoch, frame: { ...makeFrame({ sheets: [], tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], [4, "body", {}, []]]]]] }), url } }];
const pushState = (url: string, epoch: number) => [[0, "nav", { epoch, url, title: "", kind: "spa" }]];

describe("live: the address bar", () => {
  let blobMock: ReturnType<typeof installBlobUrlMocks>;
  let mount: HTMLElement;
  let ws: FakeSocket;
  let player: LivePlayer;
  /** The NAV the viewer sent last: its `s`. */
  const lastNav = (): number => {
    const b = ws.sent.filter((x) => x[0] === 0x24).at(-1)!;
    return JSON.parse(new TextDecoder().decode(b.subarray(5))).s;
  };

  beforeEach(async () => {
    blobMock = installBlobUrlMocks();
    vi.stubGlobal("WebSocket", FakeSocket);
    mount = document.createElement("div");
    document.body.appendChild(mount);
    const opening = createLivePlayer(mount, { src: "ws://test", cache: false });
    await tick(5);
    ws = FakeSocket.last!;
    ws.push(frame(0x01, 0, { v: 1, serverTime: Date.now(), seqHead: 1, t0: Date.now(), clientId: 1, canControl: true, meta: null }));
    ws.push(frame(0x02, 1, page("https://a.test/", 0)));
    player = await opening;
    ws.push(frame(0x22, 1, { you: true, holder: 1 }));
    await tick();
    expect(player.url()).toBe("https://a.test/");
  });
  afterEach(() => {
    player.destroy();
    mount.remove();
    blobMock.restore();
    vi.unstubAllGlobals();
  });

  it("a slow document navigation keeps the typed URL through the old page's pushStates, older commits and a late NAV_RESULT", async () => {
    expect(player.navigate("b.test/slow")).toBe(true);
    const s = lastNav();
    expect([player.url(), player.loading()]).toEqual(["https://b.test/slow", true]);
    // A pushState of the old page published before the navigation ran.
    ws.push(frame(0x03, 2, pushState("https://a.test/before", 0)));
    await tick();
    expect([player.url(), player.loading()]).toEqual(["https://b.test/slow", true]);
    ws.push(frame(0x28, 2, { s, ok: true, newDoc: true, from: 2, url: "https://b.test/slow" }));
    await tick();
    expect([player.url(), player.loading()]).toEqual(["https://b.test/slow", true]);
    // The old page keeps changing its URL while the new document loads (an SPA does).
    ws.push(frame(0x03, 3, pushState("https://a.test/during", 0)));
    await tick();
    expect([player.url(), player.loading()]).toEqual(["https://b.test/slow", true]);
    // The new document commits (here at its redirected address).
    ws.push(frame(0x02, 4, page("https://b.test/landed", 1)));
    await tick();
    expect([player.url(), player.loading()]).toEqual(["https://b.test/landed", false]);
    // The page's own pushState after that is shown.
    ws.push(frame(0x03, 5, pushState("https://b.test/landed?q=1", 1)));
    await tick();
    expect(player.url()).toBe("https://b.test/landed?q=1");
  });

  it("the nav that heralds a new document does not commit it: the bar and the page change together", async () => {
    player.navigate("https://d.test/");
    const s = lastNav();
    ws.push(frame(0x28, 1, { s, ok: true, newDoc: true, from: 1, url: "https://d.test/" }));
    await tick();
    // The engine's `nav` (load) for the new document, ahead of its keyframe.
    ws.push(frame(0x03, 2, [[0, "nav", { epoch: 1, url: "https://d.test/", title: "", kind: "load" }]]));
    await tick();
    expect([player.url(), player.loading()]).toEqual(["https://d.test/", true]);
    // A cancelled navigation would leave the old page: its URL is what shows then.
    player.stop();
    await tick();
    expect([player.url(), player.loading()]).toEqual(["https://a.test/", false]);
    player.navigate("https://d.test/");
    const s2 = lastNav();
    ws.push(frame(0x28, 2, { s: s2, ok: true, newDoc: true, from: 2, url: "https://d.test/" }));
    ws.push(frame(0x02, 3, page("https://d.test/", 1)));
    await tick();
    expect([player.url(), player.loading()]).toEqual(["https://d.test/", false]);
  });

  it("a document commit published before the navigation ran does not end it", async () => {
    player.navigate("https://c.test/");
    const s = lastNav();
    // Another document (an earlier navigation's) commits, published before this one ran.
    ws.push(frame(0x02, 2, page("https://old.test/", 1)));
    await tick();
    ws.push(frame(0x28, 2, { s, ok: true, newDoc: true, from: 2, url: "https://c.test/" }));
    await tick();
    expect([player.url(), player.loading()]).toEqual(["https://c.test/", true]);
    ws.push(frame(0x02, 3, page("https://c.test/", 2)));
    await tick();
    expect([player.url(), player.loading()]).toEqual(["https://c.test/", false]);
  });

  it("a same-document navigation (SPA route) commits with its pushState, even one that arrives before NAV_RESULT", async () => {
    player.navigate("https://a.test/#section");
    const s = lastNav();
    ws.push(frame(0x03, 2, pushState("https://a.test/#section", 0)));
    await tick();
    expect(player.loading()).toBe(true);
    ws.push(frame(0x28, 2, { s, ok: true, newDoc: false, from: 1, url: "https://a.test/#section" }));
    await tick();
    expect([player.url(), player.loading()]).toEqual(["https://a.test/#section", false]);
  });

  it("back to an SPA history entry commits when the page reaches that entry's URL", async () => {
    ws.push(frame(0x03, 2, pushState("https://a.test/results?q=x", 0)));
    await tick();
    player.back();
    const s = lastNav();
    ws.push(frame(0x28, 2, { s, ok: true, newDoc: true, from: 2, url: "https://a.test/" }));
    await tick();
    // The page reports some other URL change first: not the entry.
    ws.push(frame(0x03, 3, pushState("https://a.test/results?q=x&t=1", 0)));
    await tick();
    expect(player.loading()).toBe(true);
    ws.push(frame(0x03, 4, pushState("https://a.test/", 0)));
    await tick();
    expect([player.url(), player.loading()]).toEqual(["https://a.test/", false]);
  });

  it("a failed navigation ends the intent at once", async () => {
    player.navigate("https://nope.invalid/");
    const s = lastNav();
    ws.push(frame(0x28, 1, { s, ok: false, newDoc: false, from: 1, error: "net::ERR_NAME_NOT_RESOLVED" }));
    await tick();
    expect([player.url(), player.loading()]).toEqual(["https://a.test/", false]);
    expect(player.navError()).toContain("ERR_NAME_NOT_RESOLVED");
  });
});
