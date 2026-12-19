import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { computeFitTransform, createPlayer } from "../src/player";
import type { DcastDocument } from "../src/types";
import { makeDoc, makeFrame } from "./helpers";

describe("createPlayer headless imperative API", () => {
  let mount: HTMLDivElement;

  beforeEach(() => {
    mount = document.createElement("div");
    document.body.appendChild(mount);
  });

  afterEach(() => {
    mount.remove();
    vi.restoreAllMocks();
  });

  it("computes accurate fit transforms for contain, cover, and none", () => {
    expect(computeFitTransform(500, 500, 1000, 500, "contain")).toEqual({
      scale: 0.5,
      offsetX: 0,
      offsetY: 125,
    });
    expect(computeFitTransform(500, 500, 1000, 500, "cover")).toEqual({
      scale: 1,
      offsetX: -250,
      offsetY: 0,
    });
    expect(computeFitTransform(500, 500, 1000, 500, "none")).toEqual({
      scale: 1,
      offsetX: 0,
      offsetY: 0,
    });
  });

  it("returns BOTH recorded viewport coords and scaled screen coords from rect() and cursor()", async () => {
    // Stage measures 500x500 around a 1000x500 viewport -> contain gives scale=0.5, offsetX=0, offsetY=125
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      if (this.hasAttribute?.("data-dc-stage")) {
        return { left: 0, top: 0, right: 500, bottom: 500, width: 500, height: 500, x: 0, y: 0, toJSON() {} } as DOMRect;
      }
      if (this.id === "cta") {
        return { left: 200, top: 100, right: 360, bottom: 140, width: 160, height: 40, x: 200, y: 100, toJSON() {} } as DOMRect;
      }
      return { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0, x: 0, y: 0, toJSON() {} } as DOMRect;
    });

    const doc: DcastDocument = makeDoc({
      events: [
        [0, "kf", { epoch: 0, frame: makeFrame() }],
        [300, "ptr", { epoch: 0, k: "m", x: 280, y: 120, id: 8, sel: "#cta", label: "Deploy" }],
      ],
    });

    const player = await createPlayer(mount, { src: doc, fit: "contain" });
    await player.seek(350);

    // Mock the element's rect inside the iframe's own DOM realm
    const ctaEl = mount.querySelector("iframe")!.contentDocument!.getElementById("cta")!;
    ctaEl.getBoundingClientRect = () =>
      ({ left: 200, top: 100, right: 360, bottom: 140, width: 160, height: 40, x: 200, y: 100, toJSON() {} }) as DOMRect;

    const bySel = player.rect("#cta")!;
    expect(bySel).toEqual({
      x: 200,
      y: 100,
      w: 160,
      h: 40,
      visible: true,
      screen: { x: 100, y: 175, w: 80, h: 20 },
    });

    const byId = player.rect(8)!;
    expect(byId).toEqual(bySel);
    expect(player.rect("#missing")).toBeNull();

    const cur = player.cursor();
    expect(cur.x).toBe(280);
    expect(cur.y).toBe(120);
    expect(cur.screen).toEqual({ x: 140, y: 185 });
    expect(cur.targetId).toBe(8);
    expect(cur.selector).toBe("#cta");
    expect(cur.label).toBe("Deploy");

    player.destroy();
  });

  it("searches across the ENTIRE timeline (keyframes + mutations) and ignores style/script text", async () => {
    const doc: DcastDocument = makeDoc({
      events: [
        [
          0,
          "kf",
          {
            epoch: 0,
            frame: makeFrame({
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
                      [3, "head", {}, [[40, "style", {}, [[41, "#t", ".webhook { color: red; }"]]]]],
                      [
                        4,
                        "body",
                        {},
                        [
                          [5, "p", { id: "status" }, [[6, "#t", "Idle state"]]],
                          [7, "script", {}, [[8, "#t", "const webhook = 'secret';"]]],
                        ],
                      ],
                    ],
                  ],
                ],
              ],
            }),
          },
        ],
        [1000, "mut", { epoch: 0, txt: [[6, "Webhook endpoint created successfully"]] }],
        [
          2500,
          "mut",
          {
            epoch: 0,
            add: [{ p: 4, n: [10, "div", { id: "toast" }, [[11, "#t", "Retry webhook delivery"]]] }],
          },
        ],
      ],
    });

    const player = await createPlayer(mount, { src: doc });
    const hits = player.search("webhook");
    expect(hits.length).toBe(2);
    expect(hits[0].ms).toBe(1000);
    expect(hits[0].nodeId).toBe(6);
    expect(hits[0].snippet).toContain("Webhook endpoint");
    expect(hits[1].ms).toBe(2500);
    expect(hits[1].nodeId).toBe(11);
    expect(hits[1].snippet).toContain("Retry webhook");
    expect(player.search("   ")).toEqual([]);
    player.destroy();
  });

  it("supports injectCSS() (persisting across rebuilds + clean dispose), onFrame(), setCopyMode(), meta(), and on()", async () => {
    const doc: DcastDocument = makeDoc({
      events: [
        [0, "kf", { epoch: 0, frame: makeFrame() }],
        [1000, "ptr", { epoch: 0, k: "c", x: 10, y: 20, id: 8, sel: "#cta", label: "Deploy" }],
        [1500, "mark", { name: "deployed", label: "App deployed", id: 8 }],
        [2000, "kf", { epoch: 1, frame: makeFrame() }],
      ],
    });

    const player = await createPlayer(mount, { src: doc });
    let iframe = mount.querySelector("iframe")!;
    let idoc = iframe.contentDocument!;

    // meta()
    const meta = player.meta();
    expect(meta.durationMs).toBe(5000);
    expect(meta.clicks.length).toBe(1);
    expect(meta.clicks[0].selector).toBe("#cta");
    expect(meta.markers.length).toBe(1);
    expect(meta.markers[0].name).toBe("deployed");
    expect(meta.hasAudio).toBe(false);

    // injectCSS persists across keyframe rebuild and cleans up on dispose
    const disposeCss = player.injectCSS(`.hero { color: red; } url("javascript:alert(1)")`);
    expect(idoc.head.querySelector("style[data-dc-inject]")?.textContent).toContain(".hero { color: red; }");
    expect(idoc.head.querySelector("style[data-dc-inject]")?.textContent?.toLowerCase()).not.toContain("javascript:");

    await player.seek(2500);
    // (The new keyframe's document is in a new iframe.)
    iframe = mount.querySelector("iframe:last-of-type")!;
    idoc = iframe.contentDocument!;
    expect(mount.querySelectorAll("iframe").length).toBe(1);
    expect(idoc.head.querySelector("style[data-dc-inject]")).not.toBeNull();
    disposeCss();
    expect(idoc.head.querySelector("style[data-dc-inject]")).toBeNull();

    // onFrame hook receives ms and live helpers
    const seen: number[] = [];
    const disposeHook = player.onFrame((ms, ctx) => {
      seen.push(ms);
      expect(ctx.query("#cta")?.textContent).toBe("Deploy");
    });
    await player.seek(400);
    iframe = mount.querySelector("iframe:last-of-type")!;
    idoc = iframe.contentDocument!;
    expect(seen).toEqual([400]);
    disposeHook();
    await player.seek(500);
    expect(seen).toEqual([400]);

    // setCopyMode toggles iframe pointer-events & user-select
    expect(iframe.style.pointerEvents).toBe("none");
    player.setCopyMode(true);
    expect(iframe.style.pointerEvents).toBe("auto");
    expect(idoc.querySelector("style[data-dc-base]")?.textContent).toContain("user-select:text");
    player.setCopyMode(false);
    expect(iframe.style.pointerEvents).toBe("none");
    expect(idoc.querySelector("style[data-dc-base]")?.textContent).toContain("user-select:none");

    // Events emitted cleanly
    const states: boolean[] = [];
    const offState = player.on("state", (s) => states.push(s.playing));
    player.setRate(1.5);
    expect(states.length).toBe(1);
    offState();

    player.destroy();
    expect(mount.children.length).toBe(0);
  });

  it("supports playUntil(), playback event emission, and rate scaling", async () => {
    const doc: DcastDocument = makeDoc({
      events: [
        [0, "kf", { epoch: 0, frame: makeFrame() }],
        [200, "ptr", { epoch: 0, k: "c", x: 10, y: 20, id: 8, sel: "#cta", label: "Deploy" }],
        [300, "mark", { name: "step-1", label: "Clicked CTA" }],
        [350, "log", { lvl: "warn", text: "Heads up" }],
        [400, "net", { method: "POST", url: "/api/deploy", status: 200, durMs: 42 }],
      ],
    });

    const player = await createPlayer(mount, { src: doc });
    // Fake clock once the first frame is up (createPlayer waits for a painted frame).
    let fakeNow = 0;
    let rafQueue: FrameRequestCallback[] = [];
    vi.spyOn(performance, "now").mockImplementation(() => fakeNow);
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => {
      rafQueue.push(cb);
      return rafQueue.length;
    });
    vi.stubGlobal("cancelAnimationFrame", () => {
      rafQueue = [];
    });
    const seen: string[] = [];
    player.on("click", (e) => seen.push(`click:${e.selector}`));
    player.on("marker", (e) => seen.push(`mark:${e.name}`));
    player.on("console", (e) => seen.push(`log:${e.level}`));
    player.on("network", (e) => seen.push(`net:${e.status}`));

    player.setRate(2);
    const done = player.playUntil(500);
    // Advance 300ms wall clock at 2x rate -> 600ms >= 500ms target
    fakeNow = 300;
    const cb = rafQueue.shift()!;
    cb(fakeNow);
    await done;

    expect(seen).toEqual(["click:#cta", "mark:step-1", "log:warn", "net:200"]);
    player.destroy();
  });
});
