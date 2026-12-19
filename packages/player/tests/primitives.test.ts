import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { annotations, retarget, retargetCursor } from "../src/extras";
import { createPlayer } from "../src/player";
import type { DcastDocument } from "../src/types";
import { makeDoc, makeFrame } from "./helpers";

describe("@domcast/player/extras over the core hooks", () => {
  let mount: HTMLDivElement;

  beforeEach(() => {
    mount = document.createElement("div");
    document.body.appendChild(mount);
  });

  afterEach(() => {
    mount.remove();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("annotations(): sorted list, one event per annotation playback passes, none on seek", async () => {
    let now = 0;
    let raf: FrameRequestCallback[] = [];
    vi.spyOn(performance, "now").mockImplementation(() => now);
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => raf.push(cb));
    vi.stubGlobal("cancelAnimationFrame", () => {
      raf = [];
    });
    const doc: DcastDocument = makeDoc({
      annotations: [
        { id: "late", t: 1000, kind: "note", text: "Late" },
        { id: "start", t: 0, kind: "chapter", text: "Start" },
        { id: "mid", t: 400, dur: 200, kind: "callout", text: "Mid", target: { sel: "#cta" } },
      ],
    });
    doc.meta.durationMs = 1000;
    const player = await createPlayer(mount, { src: doc });
    const track = annotations(player);
    expect(track.list().map((a) => a.id)).toEqual(["start", "mid", "late"]);
    track.list()[0].text = "x";
    expect(track.list()[0].text).toBe("Start");

    const seen: string[] = [];
    track.on((a) => seen.push(a.id));
    await player.seek(300);
    expect(seen).toEqual([]);
    await player.seek(0);
    player.play();
    for (const t of [250, 500, 1200]) {
      now = t;
      raf.shift()?.(now);
    }
    // The last annotation sits exactly at the end and is still delivered.
    expect(seen).toEqual(["start", "mid", "late"]);
    track.dispose();
    player.destroy();
  });

  it("annotations() of a file without a track is empty", async () => {
    const player = await createPlayer(mount, { src: makeDoc() });
    expect(annotations(player).list()).toEqual([]);
    player.destroy();
  });

  it("retarget() lays the replay out at another viewport and color scheme", async () => {
    const doc = makeDoc({
      events: [
        [0, "kf", { epoch: 0, frame: makeFrame() }],
        [100, "vp", { w: 1200, h: 700, dpr: 1 }],
      ],
    });
    const player = await createPlayer(mount, {
      src: doc,
      transform: retarget({ viewport: { w: 390, h: 844 }, colorScheme: "dark" }),
    });
    const iframe = mount.querySelector("iframe")!;
    expect([iframe.style.width, iframe.style.height]).toEqual(["390px", "844px"]);
    expect(iframe.style.colorScheme).toBe("dark");
    await player.seek(200);
    expect(iframe.style.width).toBe("390px");
    expect(player.meta().viewport).toMatchObject({ w: 390, h: 844, dpr: 1 });
    expect(player.doc().meta.colorScheme).toBe("dark");
    player.destroy();
  });

  it("retargetCursor() follows the target element through tx/ty", async () => {
    const doc = makeDoc({
      events: [
        [0, "kf", { epoch: 0, frame: makeFrame() }],
        [100, "ptr", { epoch: 0, k: "m", x: 999, y: 999, id: 8, tx: 0.25, ty: 0.5 }],
        [200, "ptr", { epoch: 0, k: "m", x: 7, y: 9 }],
      ],
    });
    const player = await createPlayer(mount, { src: doc, fit: "none" });
    // Replay nodes live in the iframe's realm.
    const realm = mount.querySelector("iframe")!.contentWindow as unknown as typeof globalThis;
    vi.spyOn(realm.Element.prototype, "getBoundingClientRect").mockImplementation(
      () => ({ left: 100, top: 40, width: 80, height: 20, right: 180, bottom: 60, x: 100, y: 40 }) as DOMRect,
    );
    const c = retargetCursor(player);
    await player.seek(150);
    expect([c.cursor().x, c.cursor().y]).toEqual([120, 50]);
    await player.seek(250); // latest event has no target: recorded position
    expect([c.cursor().x, c.cursor().y]).toEqual([7, 9]);
    c.dispose();
    player.destroy();
  });
});
