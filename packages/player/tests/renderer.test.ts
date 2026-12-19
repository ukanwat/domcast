import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { decodeDcastBuffer } from "../src/decode";
import { createPlayer } from "../src/player";
// Pixels (`can`, tiles) are shown by media.min.js; registering it here stands in for loading it.
import "../src/media";
import { CSP_POLICY, SANDBOX_ATTR } from "../src/sanitize";
import type { DcastDocument } from "../src/types";
import { encodeDcast, installBlobUrlMocks, makeDoc, makeFrame } from "./helpers";

describe("DcastRenderer & deterministic seek()", () => {
  let mount: HTMLDivElement;
  let blobMock: ReturnType<typeof installBlobUrlMocks>;

  beforeEach(() => {
    blobMock = installBlobUrlMocks();
    mount = document.createElement("div");
    document.body.appendChild(mount);
  });

  afterEach(() => {
    mount.remove();
    blobMock.restore();
    vi.restoreAllMocks();
  });

  it("applies runtime updates of a <style>'s text from a keyframe immediately", async () => {
    const frame = makeFrame();
    const body = (frame.tree as any)[3][1][3][1];
    body[3].push([40, "style", {}, [[41, "#t", ".modal{color:red}"]]]);
    const doc: DcastDocument = makeDoc({
      events: [
        [0, "kf", { epoch: 0, frame }],
        [1000, "mut", { epoch: 0, txt: [[41, ".modal{color:red}.panel{display:flex}"]] }],
      ],
    });
    const player = await createPlayer(mount, { src: doc });
    const idoc = mount.querySelector("iframe")!.contentDocument!;
    await player.seek(500);
    expect(idoc.querySelectorAll("style:not([data-dc-base])")[0]?.textContent ?? "").not.toContain(".panel");
    await player.seek(1500);
    const css = Array.from(idoc.querySelectorAll("style")).map((s) => s.textContent).join("\n");
    expect(css).toContain(".panel{display:flex}");
    player.destroy();
  });

  it("handles forward incremental deltas and backward keyframe rebuilds cleanly", async () => {
    const doc: DcastDocument = makeDoc({
      meta: {
        createdAt: "2026-12-21T00:00:00.000Z",
        generator: "domcast/1.0.0",
        title: "Seek Test",
        url: "https://example.test/",
        viewport: { w: 1000, h: 500, dpr: 1 },
        colorScheme: "dark",
        durationMs: 10000,
        pages: [{ t: 0, url: "https://example.test/", title: "Page 1", epoch: 0 }],
      },
      events: [
        [0, "kf", { epoch: 0, frame: makeFrame({ colorScheme: "dark" }) }],
        [1000, "mut", { epoch: 0, txt: [[7, "Step One"]], attr: [[8, "data-step", "1"]] }],
        [2000, "mut", { epoch: 0, add: [{ p: 5, prev: 8, n: [20, "p", { id: "note" }, [[21, "#t", "Added"]]] }] }],
        [3000, "mut", { epoch: 0, rem: [20], txt: [[7, "Step Three"]] }],
        [
          5000,
          "kf",
          {
            epoch: 1,
            frame: makeFrame({
              colorScheme: "light",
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
                      [3, "head", {}, []],
                      [4, "body", {}, [[5, "h1", { id: "title" }, [[6, "#t", "Page Two"]]]]],
                    ],
                  ],
                ],
              ],
            }),
          },
        ],
        [6000, "mut", { epoch: 1, txt: [[6, "Page Two Updated"]] }],
      ],
    });

    const player = await createPlayer(mount, { src: doc });
    // Each rebuild from a keyframe is a new document in a new iframe (shown when its gate opens).
    let iframe = mount.querySelector("iframe")!;
    let idoc = iframe.contentDocument!;
    const again = (): void => {
      iframe = mount.querySelector("iframe:last-of-type")!;
      idoc = iframe.contentDocument!;
    };

    // t=0 initial keyframe
    expect(idoc.getElementById("title")?.textContent).toBe("Hello World");
    // The recorded scheme is the page's preference: carried by the replay <iframe> element, never
    // forced into the document (tests/chrome/color-scheme.mjs checks the rendering).
    expect(iframe.style.colorScheme).toBe("dark");
    expect(idoc.querySelector("style[data-dc-base]")?.textContent).not.toContain("color-scheme");
    expect(idoc.querySelector("style[data-dc-base]")?.textContent).toContain("scrollbar-gutter:stable");

    // Forward incremental delta within same keyframe (DOM node identity preserved!)
    const h1Ref = idoc.getElementById("title");
    await player.seek(1500);
    expect(idoc.getElementById("title")).toBe(h1Ref);
    expect(idoc.getElementById("title")?.textContent).toBe("Step One");
    expect(idoc.getElementById("cta")?.getAttribute("data-step")).toBe("1");

    await player.seek(2500);
    expect(idoc.getElementById("note")?.textContent).toBe("Added");

    await player.seek(3500);
    expect(idoc.getElementById("note")).toBeNull();
    expect(idoc.getElementById("title")?.textContent).toBe("Step Three");

    // Cross keyframe forward -> epoch 1
    await player.seek(6500);
    again();
    expect(idoc.getElementById("title")?.textContent).toBe("Page Two Updated");
    expect(iframe.style.colorScheme).toBe("light");

    // Backward seek across keyframe boundary -> rebuilds epoch 0 + replays up to 2200ms
    await player.seek(2200);
    again();
    expect(idoc.getElementById("title")?.textContent).toBe("Step One");
    expect(idoc.getElementById("note")?.textContent).toBe("Added");

    // Backward seek within same keyframe -> rebuilds epoch 0 to t=500ms
    await player.seek(500);
    again();
    expect(idoc.getElementById("title")?.textContent).toBe("Hello World");
    expect(idoc.getElementById("note")).toBeNull();
    expect(idoc.getElementById("cta")?.getAttribute("data-step")).toBeNull();

    player.destroy();
  });

  it("reconstructs SVG/MathML namespaces, ShadowRoot, nested #f iframe, blob assets, inputs, dialog, ptr classes, and canvas fallback", async () => {
    const imgBytes = new Uint8Array([1, 2, 3, 4]);
    const canvasBytes = new Uint8Array([5, 6, 7, 8]);
    const doc: DcastDocument = makeDoc({
      assets: {
        img1: { off: 0, len: 0, mime: "image/webp" },
        can1: { off: 0, len: 0, mime: "image/webp" },
      },
      events: [
        [
          0,
          "kf",
          {
            epoch: 0,
            frame: makeFrame({
              sheets: [
                { id: 1, css: `.hero { background-image: url("dcast://a/img1"); }` },
                { id: 2, css: `.shadow-text { color: teal; }`, adopted: true },
              ],
              adoptedSheets: [2],
              inputs: [
                { id: 30, val: "alice@example.com" },
                { id: 31, chk: true },
                { id: 32, sel: 1 },
              ],
              topLayer: [{ id: 40, kind: "dialog-modal" }],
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
                      [3, "head", {}, []],
                      [
                        4,
                        "body",
                        {},
                        [
                          [10, "img", { id: "logo", src: "dcast://a/img1" }],
                          [
                            11,
                            "svg",
                            { id: "icon", viewBox: "0 0 16 16" },
                            [[12, "path", { d: "M0 0h16v16H0z" }]],
                            "svg",
                          ],
                          [
                            13,
                            "math",
                            { id: "formula" },
                            [[14, "mi", {}, [[15, "#t", "x"]]]],
                            "math",
                          ],
                          [
                            20,
                            "div",
                            { id: "host" },
                            [
                              [
                                21,
                                "#s",
                                "closed",
                                [2],
                                [[22, "span", { class: "shadow-text" }, [[23, "#t", "Inside Shadow"]]]],
                              ],
                            ],
                          ],
                          [
                            25,
                            "iframe",
                            { id: "nested" },
                            [
                              [
                                26,
                                "#f",
                                {
                                  url: "https://nested.test/",
                                  title: "Nested",
                                  vp: { w: 200, h: 100, dpr: 1 },
                                  scroll: [0, 0],
                                  sheets: [{ id: 1, css: "p { color: blue; }" }],
                                  tree: [
                                    0,
                                    "#doc",
                                    {},
                                    [
                                      [
                                        1,
                                        "html",
                                        {},
                                        [
                                          [2, "head", {}, []],
                                          [3, "body", {}, [[4, "p", { id: "inner-p" }, [[5, "#t", "Nested OK"]]]]],
                                        ],
                                      ],
                                    ],
                                  ],
                                },
                              ],
                            ],
                          ],
                          [30, "input", { id: "email", type: "text" }],
                          [31, "input", { id: "agree", type: "checkbox" }],
                          [
                            32,
                            "select",
                            { id: "plan" },
                            [
                              [33, "option", { value: "free" }, [[34, "#t", "Free"]]],
                              [35, "option", { value: "pro" }, [[36, "#t", "Pro"]]],
                            ],
                          ],
                          [40, "dialog", { id: "modal" }, [[41, "#t", "Modal Body"]]],
                          [50, "button", { id: "btn" }, [[51, "#t", "Save"]]],
                          [60, "canvas", { id: "chart", width: "300", height: "150" }],
                        ],
                      ],
                    ],
                  ],
                ],
              ],
            }),
          },
        ],
        [
          100,
          "ptr",
          { epoch: 0, k: "d", x: 120, y: 80, id: 50, sel: "#btn", label: "Save", hover: [50], focus: 50 },
        ],
        [200, "can", { epoch: 0, id: 60, asset: "can1", w: 300, h: 150 }],
      ],
    });

    const binary = encodeDcast(doc, { img1: imgBytes, can1: canvasBytes });
    const player = await createPlayer(mount, { src: binary });
    await player.seek(250);

    const idoc = mount.querySelector("iframe")!.contentDocument!;

    // dcast://a/<hash> resolved to blob: in both attribute AND stylesheet CSS
    const imgUrl = idoc.getElementById("logo")?.getAttribute("src");
    expect(imgUrl).toMatch(/^blob:/);
    const sheetText = idoc.querySelector('style[data-dc-sheet="1"]')?.textContent || "";
    expect(sheetText).toContain(`url("${imgUrl}")`);

    // SVG & MathML namespaces
    expect(idoc.getElementById("icon")?.namespaceURI).toBe("http://www.w3.org/2000/svg");
    expect(idoc.getElementById("icon")?.firstElementChild?.namespaceURI).toBe("http://www.w3.org/2000/svg");
    expect(idoc.getElementById("formula")?.namespaceURI).toBe("http://www.w3.org/1998/Math/MathML");

    // ShadowRoot opened on replay + content present
    const host = idoc.getElementById("host")!;
    expect(host.shadowRoot).not.toBeNull();
    expect(host.shadowRoot?.querySelector(".shadow-text")?.textContent).toBe("Inside Shadow");

    // Nested #f iframe sandboxed with CSP
    const nested = idoc.getElementById("nested") as HTMLIFrameElement;
    expect(nested.getAttribute("sandbox")).toBe(SANDBOX_ATTR);
    expect(nested.contentDocument?.head.firstElementChild?.getAttribute("content")).toBe(CSP_POLICY);
    expect(nested.contentDocument?.getElementById("inner-p")?.textContent).toBe("Nested OK");

    // Live form states
    expect((idoc.getElementById("email") as HTMLInputElement).value).toBe("alice@example.com");
    expect((idoc.getElementById("agree") as HTMLInputElement).checked).toBe(true);
    expect((idoc.getElementById("plan") as HTMLSelectElement).selectedIndex).toBe(1);

    // Top-layer dialog
    expect(idoc.getElementById("modal")?.hasAttribute("open")).toBe(true);

    // Pointer hover/focus/active state (in data-dc-s, outside the recorded class)
    const btn = idoc.getElementById("btn")!;
    expect(btn.matches("[data-dc-s~=hover][data-dc-s~=focus][data-dc-s~=active]")).toBe(true);

    // The canvas shows its latest frame as its background (media.min.js). jsdom parses neither
    // that background nor images, so this is checked in real engines by tests/chrome/seek-paint.mjs
    // and tests/chrome/engines.mjs.

    player.destroy();
    // Blob URLs revoked cleanly on destroy
    expect(blobMock.revoked.length).toBe(2);
    // Sanity check decodeDcastBuffer import stayed unused-free
    expect(typeof decodeDcastBuffer).toBe("function");
  });

  it("scrubs document.getAnimations() deterministically on seek()", async () => {
    const doc = makeDoc();
    const player = await createPlayer(mount, { src: doc, syncAnimations: true });
    const idoc = mount.querySelector("iframe")!.contentDocument!;

    // A CSS animation always has its element as the effect's target (on the document's timeline).
    const mockAnim = {
      currentTime: 0,
      playState: "running",
      playbackRate: 1,
      effect: { target: idoc.body },
      timeline: (idoc as Document & { timeline?: unknown }).timeline,
      pause: vi.fn(),
      play: vi.fn(),
    } as unknown as Animation;

    (idoc as Document & { getAnimations: () => Animation[] }).getAnimations = () => [mockAnim];

    // Not recorded, on nothing built after the keyframe: it runs from the keyframe (t=0) on every
    // path, never from when the player first saw it.
    await player.seek(1000);
    expect(mockAnim.pause).toHaveBeenCalled(); // paused player: frozen at t
    expect(mockAnim.currentTime).toBe(1000);

    await player.seek(1450);
    expect(mockAnim.currentTime).toBe(1450);

    await player.seek(2000);
    expect(mockAnim.currentTime).toBe(2000);

    // A backward seek rebuilds from the keyframe into a new document (a new iframe): the same
    // animation there is timed the same way.
    await player.seek(1450);
    (mount.querySelector("iframe:last-of-type")!.contentDocument as Document & { getAnimations: () => Animation[] }).getAnimations = () => [mockAnim];
    mockAnim.currentTime = 0;
    await player.seek(1450);
    expect(mockAnim.currentTime).toBe(1450);

    player.destroy();
  });
});
