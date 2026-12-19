import { describe, expect, it } from "vitest";
import {
  DCAST_MAGIC,
  FLAG_HAS_AUDIO,
  FLAG_HAS_TRACE,
  FLAG_SANITIZED,
  decodeDcastBuffer,
  type DcastDocument,
  type DcastEvent,
  type FrameSnapshot,
} from "@domcast/player";
import { sha256Short } from "../src/assets";
import {
  assembleStandaloneHtml,
  packDcast,
  trimDcastDocument,
} from "../src/packer";

function makeBaseFrame(url = "https://example.com/app"): FrameSnapshot {
  return {
    url,
    title: "Example App",
    vp: { w: 1280, h: 720, dpr: 2 },
    colorScheme: "dark",
    scroll: [0, 0],
    sheets: [
      {
        id: 1,
        css: `body { background-image: url("https://cdn.example.com/bg.png"); } .evil { background: url("javascript:alert(1)"); width: expression(alert(1)); }`,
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
            [
              3,
              "head",
              {},
              [
                [4, "meta", { "http-equiv": "refresh", content: "0;url=https://evil.test" }],
                [5, "link", { rel: "stylesheet", href: "https://cdn.example.com/cors.css" }],
                [6, "script", {}, [[7, "#t", "window.__pwned = true;"]]],
              ],
            ],
            [
              8,
              "body",
              {},
              [
                [
                  9,
                  "img",
                  {
                    src: "https://cdn.example.com/logo.png",
                    onerror: "alert(1)",
                    alt: "logo",
                  },
                ],
                [
                  10,
                  "a",
                  {
                    href: "https://docs.example.com/guide",
                    onclick: "evil()",
                  },
                  [[11, "#t", "Read docs"]],
                ],
                [
                  12,
                  "a",
                  { href: "javascript:alert(2)" },
                  [[13, "#t", "Bad link"]],
                ],
                [14, "noscript", {}, [[15, "#t", "hidden"]]],
                [
                  16,
                  "iframe",
                  { src: "https://evil.example.com", srcdoc: "<script>alert(3)</script>" },
                ],
                [
                  17,
                  "img",
                  { src: "https://missing.example.com/unfetched.png", alt: "unfetched" },
                ],
              ],
            ],
          ],
        ],
      ],
    ],
  };
}

describe("packer (.dcast v1 binary codec & sanitizer)", () => {
  it("packs binary .dcast v1 decodable by @domcast/player with exact magic, flags, assets, and audio", async () => {
    const imgBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 1, 2, 3, 4]);
    const bgBytes = new Uint8Array([10, 20, 30, 40, 50]);
    const fontBytes = new Uint8Array([0x77, 0x4f, 0x46, 0x32, 9, 8, 7]);
    const audioBytes = new Uint8Array([0x4f, 0x67, 0x67, 0x53, 0, 2, 0, 0]);
    const canvasBytes = new Uint8Array([0x52, 0x49, 0x46, 0x46, 1, 1, 1, 1]);

    const imgHash = await sha256Short(imgBytes);
    const bgHash = await sha256Short(bgBytes);
    const fontHash = await sha256Short(fontBytes);
    const audioHash = await sha256Short(audioBytes);
    const canvasHash = await sha256Short(canvasBytes);

    const events: DcastEvent[] = [
      [0, "kf", { epoch: 0, frame: makeBaseFrame() }],
      [1200, "can", { epoch: 0, id: 50, asset: "dcast://canvas/50/1200.webp", w: 300, h: 150 }],
      [1500, "log", { lvl: "info", text: "Hello trace" }],
    ];

    const packed = await packDcast({
      meta: {
        createdAt: "2026-12-21T00:00:00.000Z",
        generator: "domcast-extension/1.0.0",
        title: "Test Recording",
        url: "https://example.com/app",
        viewport: { w: 1280, h: 720, dpr: 2 },
        colorScheme: "dark",
        durationMs: 2000,
        pages: [{ t: 0, url: "https://example.com/app", title: "Example App", epoch: 0 }],
      },
      events,
      assets: [
        { hash: imgHash, mime: "image/png", bytes: imgBytes, origUrl: "https://cdn.example.com/logo.png" },
        // Duplicate hash should be deduplicated automatically
        { hash: imgHash, mime: "image/png", bytes: imgBytes, origUrl: "https://cdn.example.com/logo-dup.png" },
        { hash: bgHash, mime: "image/png", bytes: bgBytes, origUrl: "https://cdn.example.com/bg.png" },
        { hash: fontHash, mime: "font/woff2", bytes: fontBytes, origUrl: "https://cdn.example.com/inter.woff2" },
        { hash: canvasHash, mime: "image/webp", bytes: canvasBytes, origUrl: "dcast://canvas/50/1200.webp" },
      ],
      audio: [
        {
          id: "mic_1",
          hash: audioHash,
          mime: "audio/ogg; codecs=opus",
          bytes: audioBytes,
          startMs: 250,
          kind: "mic",
        },
      ],
      fetchedStylesheets: {
        "https://cdn.example.com/cors.css": `@font-face { font-family: Inter; src: url("inter.woff2") format("woff2"); }`,
      },
      trace: true,
    });

    // Exact 8-byte magic header check
    expect(Array.from(packed.subarray(0, 8))).toEqual(Array.from(DCAST_MAGIC));

    // Round-trip decode with @domcast/player
    const decoded = await decodeDcastBuffer(packed);
    try {
      expect(decoded.flags).toBe(FLAG_SANITIZED | FLAG_HAS_AUDIO | FLAG_HAS_TRACE);
      expect(decoded.doc.v).toBe(1);
      expect(decoded.doc.meta.title).toBe("Test Recording");
      expect(decoded.doc.meta.durationMs).toBe(2000);

      // Deduplicated assets + attached audio asset
      expect(Object.keys(decoded.doc.assets).sort()).toEqual(
        [imgHash, bgHash, fontHash, canvasHash, audioHash].sort(),
      );
      expect(decoded.assetUrls.has(imgHash)).toBe(true);
      expect(decoded.assetUrls.has(audioHash)).toBe(true);

      // Audio track present
      expect(decoded.doc.audio).toHaveLength(1);
      expect(decoded.doc.audio?.[0]).toMatchObject({
        id: "mic_1",
        asset: audioHash,
        startMs: 250,
        kind: "mic",
      });

      // Verify DOM sanitization + URL rewriting
      const kf = decoded.doc.events.find((e) => e[1] === "kf")!;
      expect(kf).toBeDefined();
      const frame = kf[2] as unknown as { frame: FrameSnapshot };
      const serializedJson = JSON.stringify(frame.frame);

      // Forbidden tags & handlers MUST be gone
      expect(serializedJson).not.toContain("window.__pwned");
      expect(serializedJson).not.toContain("onerror");
      expect(serializedJson).not.toContain("onclick");
      expect(serializedJson).not.toContain("javascript:");
      expect(serializedJson).not.toContain("srcdoc");
      expect(serializedJson).not.toContain("expression(");
      expect(serializedJson).not.toContain('"noscript"');
      expect(serializedJson).not.toContain("http-equiv");

      // Rewritten asset URLs + zero unresolved http(s) asset subresources
      expect(serializedJson).toContain(`dcast://a/${imgHash}`);
      expect(serializedJson).toContain(`dcast://a/${bgHash}`);
      expect(serializedJson).toContain(`dcast://a/${fontHash}`);
      expect(serializedJson).not.toContain("https://missing.example.com/unfetched.png");
      expect(serializedJson).not.toContain("https://cdn.example.com/logo.png");
      expect(serializedJson).not.toContain("https://evil.example.com");

      // Hyperlink <a href="https://docs.example.com/guide"> preserved
      expect(serializedJson).toContain("https://docs.example.com/guide");

      // CORS stylesheet was inlined into frame.sheets with rewritten font URL
      expect(frame.frame.sheets.length).toBeGreaterThanOrEqual(2);
      expect(frame.frame.sheets.some((s) => s.css.includes(`dcast://a/${fontHash}`))).toBe(true);

      // Canvas event asset reference rewritten to hash
      const canEv = decoded.doc.events.find((e) => e[1] === "can");
      expect(canEv?.[2]).toMatchObject({ asset: canvasHash });
    } finally {
      decoded.dispose();
    }
  });

  it("trims timeline cleanly while preserving anchor keyframe and rebasing audio", () => {
    const doc: DcastDocument = {
      v: 1,
      meta: {
        createdAt: "2026-12-21T00:00:00.000Z",
        generator: "test",
        title: "Trim Test",
        url: "https://example.com",
        viewport: { w: 800, h: 600, dpr: 1 },
        colorScheme: "light",
        durationMs: 10000,
        pages: [{ t: 0, url: "https://example.com", title: "Home", epoch: 0 }],
        markers: [
          { t: 1000, name: "early" },
          { t: 4000, name: "mid" },
          { t: 9000, name: "late" },
        ],
      },
      assets: {},
      audio: [{ id: "m1", asset: "deadbeef01234567", startMs: 1000, kind: "mic" }],
      events: [
        [0, "kf", { epoch: 0, frame: makeBaseFrame() }],
        [1500, "mut", { epoch: 0, txt: [[11, "before"]] }],
        [3000, "mut", { epoch: 0, txt: [[11, "inside"]] }],
        [8000, "mut", { epoch: 0, txt: [[11, "after"]] }],
      ],
    };

    const trimmed = trimDcastDocument(doc, 2500, 6000);
    expect(trimmed.meta.durationMs).toBe(3500);
    expect(trimmed.events[0][0]).toBe(0);
    expect(trimmed.events[0][1]).toBe("kf");
    expect(trimmed.events.some((e) => e[1] === "mut" && e[0] === 500)).toBe(true);
    expect(trimmed.events.some((e) => e[1] === "mut" && e[2].txt?.[0][1] === "after")).toBe(false);
    expect(trimmed.meta.markers).toEqual([{ t: 1500, name: "mid" }]);
    expect(trimmed.audio?.[0]).toMatchObject({ startMs: 0, offsetMs: 1500 });
  });

  it("assembles standalone zero-network HTML escaping </script> tags", async () => {
    const fakeDcast = new Uint8Array([0x44, 0x43, 0x41, 0x53, 0x54, 1, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0]);
    const html = assembleStandaloneHtml(
      fakeDcast,
      `window.domcast={createPlayer:function(){/* </script> */return Promise.resolve();}};`,
      `My <Demo> & "Recording"`,
    );
    expect(html).toContain("<!doctype html>");
    expect(html).toContain("My &lt;Demo&gt; &amp; &quot;Recording&quot;");
    expect(html).toContain("<\\/script>");
    expect(html).not.toContain("/* </script> */");
    expect(html).toContain("window.domcast.createPlayer");
  });
});
