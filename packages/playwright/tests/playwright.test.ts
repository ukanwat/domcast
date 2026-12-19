import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DcastEvent, FrameSnapshot } from "@domcast/capture";
import {
  DCAST_MAGIC,
  FLAG_HAS_TRACE,
  FLAG_SANITIZED,
  decodeDcastBuffer,
} from "@domcast/player";
import {
  attachDomcast,
  type PlaywrightBindingSource,
  type PlaywrightFrameLike,
  type PlaywrightPageLike,
  type PlaywrightResponseLike,
} from "../src";

class MockPlaywrightPage implements PlaywrightPageLike {
  readonly initScripts: string[] = [];
  readonly bindings = new Map<
    string,
    (source: PlaywrightBindingSource, ...args: any[]) => unknown
  >();
  readonly listeners = new Map<string, Set<(...args: any[]) => void>>();
  readonly mainFrameObj: PlaywrightFrameLike;
  currentUrl = "https://app.example/start";
  evaluated = 0;

  constructor() {
    this.mainFrameObj = {
      url: () => this.currentUrl,
      title: async () => "Start",
    };
  }

  async addInitScript(script: string | { content?: string; path?: string }) {
    this.initScripts.push(typeof script === "string" ? script : script.content ?? "");
  }

  async exposeBinding(
    name: string,
    cb: (source: PlaywrightBindingSource, ...args: any[]) => unknown,
  ) {
    this.bindings.set(name, cb);
  }

  on(event: string, listener: (...args: any[]) => void) {
    let set = this.listeners.get(event);
    if (!set) {
      set = new Set();
      this.listeners.set(event, set);
    }
    set.add(listener);
  }

  off(event: string, listener: (...args: any[]) => void) {
    this.listeners.get(event)?.delete(listener);
  }

  async evaluate<T = unknown>(): Promise<T> {
    this.evaluated += 1;
    return undefined as T;
  }

  mainFrame(): PlaywrightFrameLike {
    return this.mainFrameObj;
  }

  url(): string {
    return this.currentUrl;
  }

  viewportSize() {
    return { width: 1280, height: 720 };
  }

  // Test helpers
  emitPageEvent(event: string, ...args: unknown[]) {
    for (const fn of this.listeners.get(event) ?? []) {
      fn(...args);
    }
  }

  sendFromBrowser(name: string, ...args: unknown[]) {
    const fn = this.bindings.get(name);
    if (!fn) throw new Error(`Missing binding: ${name}`);
    return fn({ page: this, frame: this.mainFrameObj }, ...args);
  }
}

function makeSampleFrame(url: string, title: string, imgSrc: string, cssUrl: string): FrameSnapshot {
  return {
    url,
    title,
    vp: { w: 1280, h: 720, dpr: 2 },
    colorScheme: "dark",
    scroll: [0, 0],
    sheets: [
      {
        id: 1,
        css: `body { background-image: url("${cssUrl}"); }`,
      },
    ],
    tree: [
      0,
      "#doc",
      {},
      [
        [1, "#d", "html"],
        [
          2,
          "html",
          {},
          [
            [3, "head", {}, [[4, "script", {}, [[5, "#t", "alert(1)"]]]]],
            [
              6,
              "body",
              {},
              [
                [7, "img", { src: imgSrc, onerror: "evil()" }],
                [8, "a", { href: "https://example.com/docs" }, [[9, "#t", "Docs"]]],
              ],
            ],
          ],
        ],
      ],
    ],
  };
}

describe("@domcast/playwright attachDomcast()", () => {
  let tmpDir: string;

  beforeEach(() => {
    tmpDir = mkdtempSync(path.join(os.tmpdir(), "domcast-pw-test-"));
  });

  afterEach(() => {
    rmSync(tmpDir, { recursive: true, force: true });
    vi.restoreAllMocks();
  });

  it("injects capture hook via addInitScript, tracks multi-page epochs, captures & hashes assets, saves valid v1 .dcast readable by decodeDcastBuffer()", async () => {
    const page = new MockPlaywrightPage();
    const cast = await attachDomcast(page, { trace: true });

    // 1. Verify init script & bindings were installed
    expect(page.initScripts).toHaveLength(1);
    expect(page.initScripts[0]).toContain("__domcastCapture");
    expect(page.initScripts[0]).toContain("createCapture");
    expect(page.bindings.has("__domcastEmit")).toBe(true);
    expect(page.bindings.has("__domcastAsset")).toBe(true);

    // 2. Simulate real image + CSS font/background responses
    const pngBytes = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4]);
    const bgBytes = Buffer.from("<svg xmlns='http://www.w3.org/2000/svg'></svg>", "utf8");
    const pngHash = createHash("sha256").update(pngBytes).digest("hex").slice(0, 16);
    const bgHash = createHash("sha256").update(bgBytes).digest("hex").slice(0, 16);

    const pngResp: PlaywrightResponseLike = {
      url: () => "https://cdn.example/logo.png",
      status: () => 200,
      headers: () => ({ "content-type": "image/png" }),
      body: async () => pngBytes,
      request: () => ({ resourceType: () => "image" }),
    };
    const bgResp: PlaywrightResponseLike = {
      url: () => "https://app.example/assets/bg.svg",
      status: () => 200,
      headers: () => ({ "content-type": "image/svg+xml" }),
      body: async () => bgBytes,
      request: () => ({ resourceType: () => "image" }),
    };
    const cssResp: PlaywrightResponseLike = {
      url: () => "https://app.example/assets/app.css",
      status: () => 200,
      headers: () => ({ "content-type": "text/css; charset=utf-8" }),
      body: async () => Buffer.from('.hero { background: url("./bg.svg"); }', "utf8"),
      request: () => ({ resourceType: () => "stylesheet" }),
    };
    const ignoredJsonResp: PlaywrightResponseLike = {
      url: () => "https://app.example/api/users",
      status: () => 200,
      headers: () => ({ "content-type": "application/json" }),
      body: async () => Buffer.from('{"ok":true}'),
      request: () => ({ resourceType: () => "fetch" }),
    };

    page.emitPageEvent("response", pngResp);
    page.emitPageEvent("response", bgResp);
    page.emitPageEvent("response", cssResp);
    page.emitPageEvent("response", ignoredJsonResp);

    // 3. Page 1 events (epoch 0)
    const kf0: DcastEvent = [
      0,
      "kf",
      {
        epoch: 0,
        frame: makeSampleFrame(
          "https://app.example/start",
          "Start",
          "https://cdn.example/logo.png",
          "./assets/bg.svg",
        ),
      },
    ];
    page.sendFromBrowser("__domcastEmit", kf0);
    page.sendFromBrowser("__domcastEmit", [
      120,
      "log",
      { lvl: "info", text: "booted" },
    ] satisfies DcastEvent);

    await cast.mark("checkout-start", {
      label: "Start Checkout",
      selector: "#checkout",
      data: { step: 1 },
    });

    // 4. Subframe navigation should NOT increment epoch
    page.emitPageEvent("framenavigated", { url: () => "https://ads.example/frame" });

    // 5. Full main-frame navigation MUST increment epoch to 1
    page.currentUrl = "https://app.example/done";
    page.emitPageEvent("framenavigated", page.mainFrameObj);
    page.sendFromBrowser("__domcastEmit", [
      0,
      "nav",
      { epoch: 0, url: "https://app.example/done", title: "Done", kind: "load" },
    ] satisfies DcastEvent);
    page.sendFromBrowser("__domcastEmit", [
      10,
      "kf",
      {
        epoch: 0,
        frame: makeSampleFrame(
          "https://app.example/done",
          "Done",
          "https://cdn.example/logo.png",
          "https://app.example/assets/bg.svg",
        ),
      },
    ] satisfies DcastEvent);

    // 6. Save to binary .dcast v1 file
    const outFile = path.join(tmpDir, "nested", "checkout.dcast");
    const result = await cast.save(outFile);

    expect(result.path).toBe(outFile);
    expect(result.bytes).toBeGreaterThan(16);
    expect(result.assets).toBe(3); // png + svg + css
    expect(result.events).toBe(5);

    // Listeners detached after stop/save
    expect(page.listeners.get("response")?.size ?? 0).toBe(0);
    expect(page.listeners.get("framenavigated")?.size ?? 0).toBe(0);

    // 7. Read back raw bytes and verify SCHEMA.md v1 container via @domcast/player decodeDcastBuffer()
    const raw = readFileSync(outFile);
    expect(Array.from(raw.subarray(0, 8))).toEqual(Array.from(DCAST_MAGIC));

    const decoded = await decodeDcastBuffer(raw);
    try {
      expect(decoded.flags & FLAG_HAS_TRACE).toBe(FLAG_HAS_TRACE);
      expect(decoded.flags & FLAG_SANITIZED).toBe(FLAG_SANITIZED);
      expect(decoded.doc.v).toBe(1);
      expect(decoded.doc.assets[pngHash]?.mime).toBe("image/png");
      expect(decoded.doc.assets[bgHash]?.mime).toBe("image/svg+xml");
      expect(decoded.doc.meta.pages).toHaveLength(2);
      expect(decoded.doc.meta.pages[0].epoch).toBe(0);
      expect(decoded.doc.meta.pages[1].epoch).toBe(1);
      expect(decoded.doc.meta.markers?.[0].name).toBe("checkout-start");

      // Monotonic timestamps across epochs
      for (let i = 1; i < decoded.doc.events.length; i++) {
        expect(decoded.doc.events[i][0]).toBeGreaterThanOrEqual(decoded.doc.events[i - 1][0]);
      }

      // Epoch 0 and Epoch 1 properly assigned
      const navEv = decoded.doc.events.find((e) => e[1] === "nav");
      expect(navEv?.[2].epoch).toBe(1);

      // URLs rewritten to dcast://a/<hash> while hyperlinks preserved and <script>/onerror stripped!
      const kfEv = decoded.doc.events[0];
      expect(kfEv[1]).toBe("kf");
      if (kfEv[1] === "kf") {
        expect(kfEv[2].frame.sheets[0].css).toContain(`dcast://a/${bgHash}`);
        const htmlNode = kfEv[2].frame.tree[3]?.[1] as any;
        const headChildren = htmlNode[3][0][3];
        expect(headChildren).toEqual([]); // <script> stripped!
        const bodyChildren = htmlNode[3][1][3];
        expect(bodyChildren[0][2].src).toBe(`dcast://a/${pngHash}`);
        expect(bodyChildren[0][2].onerror).toBeUndefined(); // onerror stripped!
        expect(bodyChildren[1][2].href).toBe("https://example.com/docs"); // <a> preserved!
      }

      // Verify captured stylesheet's internal relative url("./bg.svg") was rewritten too
      const cssEntry = Object.entries(decoded.doc.assets).find(([, e]) => e.mime === "text/css");
      expect(cssEntry).toBeDefined();
      const metaLen = raw.readUInt32LE(8);
      const assetPack = raw.subarray(16 + metaLen);
      const cssBytes = assetPack.subarray(cssEntry![1].off, cssEntry![1].off + cssEntry![1].len);
      expect(cssBytes.toString("utf8")).toContain(`dcast://a/${bgHash}`);

      // Verify binary image bytes in pack are byte-exact
      const pngEntry = decoded.doc.assets[pngHash];
      expect(Buffer.from(assetPack.subarray(pngEntry.off, pngEntry.off + pngEntry.len))).toEqual(pngBytes);
    } finally {
      decoded.dispose();
    }
  });

  it("supports exposeFunction fallback and inline asset bytes via __domcastAsset", async () => {
    const fnMap = new Map<string, (...args: any[]) => unknown>();
    const page: PlaywrightPageLike = {
      addInitScript: vi.fn(async () => {}),
      exposeFunction: vi.fn(async (name, cb) => {
        fnMap.set(name, cb);
      }),
      on: vi.fn(),
      removeListener: vi.fn(),
      evaluate: vi.fn(async () => undefined),
    };

    const cast = await attachDomcast(page, { injectCurrent: false });
    expect(fnMap.has("__domcastEmit")).toBe(true);
    expect(fnMap.has("__domcastAsset")).toBe(true);

    const bytes = new Uint8Array([9, 8, 7, 6]);
    const expectedHash = createHash("sha256").update(bytes).digest("hex").slice(0, 16);
    const rewritten = fnMap.get("__domcastAsset")!("https://example.com/canvas.png", {
      url: "https://example.com/canvas.png",
      kind: "canvas",
      mime: "image/png",
      bytes,
    });
    expect(rewritten).toBe(`dcast://a/${expectedHash}`);

    const doc = cast.document();
    expect(doc.assets[expectedHash]?.mime).toBe("image/png");
    await cast.stop();
  });
});
