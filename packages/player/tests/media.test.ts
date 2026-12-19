import { describe, expect, it } from "vitest";
import { create } from "../src/media";
import type { DcastDocument, DcastEvent } from "../src/types";

function fakeMedia() {
  return {
    nodeType: 1,
    paused: true,
    currentTime: 0,
    duration: 10,
    muted: false,
    volume: 1,
    playbackRate: 1,
    play() {
      this.paused = false;
      return Promise.resolve();
    },
    pause() {
      this.paused = true;
    },
  };
}

function doc(events: DcastEvent[]): DcastDocument {
  return {
    v: 1,
    meta: {
      createdAt: "",
      generator: "",
      title: "",
      url: "",
      viewport: { w: 800, h: 600, dpr: 1 },
      colorScheme: "light",
      durationMs: 10000,
      pages: [],
    },
    assets: {},
    events,
  } as DcastDocument;
}

describe("media sync", () => {
  const kf = [0, "kf", { epoch: 0, frame: {} }] as unknown as DcastEvent;
  const events: DcastEvent[] = [
    kf,
    [0, "media", { epoch: 0, id: 4, k: "time", ct: 1, p: false, r: 1 }],
    [2000, "media", { epoch: 0, id: 4, k: "pause", ct: 3, p: true, r: 1 }],
    [3000, "media", { epoch: 0, id: 4, k: "rate", ct: 3.5, p: false, r: 2, vol: 0.5 }],
  ];

  it("reproduces the recorded state at any time, incl. backward seeks", () => {
    const el = fakeMedia();
    const ext = create({ doc: doc(events), assetUrls: new Map(), byId: (id) => (id === 4 ? (el as unknown as Node) : null), anims: () => [] });

    ext.sync(1500, false, 1, false); // paused player: exact position, element paused
    expect(el.currentTime).toBeCloseTo(2.5);
    expect(el.paused).toBe(true);

    ext.sync(2500, true, 1, false); // recorded pause
    expect(el.currentTime).toBeCloseTo(3);
    expect(el.paused).toBe(true);

    ext.sync(4000, true, 1.5, false); // playing at rate 2 (x player rate 1.5)
    expect(el.currentTime).toBeCloseTo(5.5);
    expect(el.paused).toBe(false);
    expect(el.playbackRate).toBeCloseTo(3);
    expect(el.volume).toBeCloseTo(0.5);

    ext.sync(500, false, 1, true); // backward
    expect(el.currentTime).toBeCloseTo(1.5);
    expect(el.paused).toBe(true);
    expect(el.muted).toBe(true);
  });

  it("lets a playing element run and corrects only real drift", () => {
    const el = fakeMedia();
    const ext = create({ doc: doc(events), assetUrls: new Map(), byId: () => el as unknown as Node, anims: () => [] });
    ext.sync(1000, true, 1, false);
    el.currentTime = 2.1; // element ahead by 100 ms: left alone
    ext.sync(1000, true, 1, false);
    expect(el.currentTime).toBeCloseTo(2.1);
    el.currentTime = 4; // 2 s off: corrected
    ext.sync(1000, true, 1, false);
    expect(el.currentTime).toBeCloseTo(2);
  });

  it("follows events appended after creation (live streams)", () => {
    const el = fakeMedia();
    const live = doc([kf]);
    const ext = create({ doc: live, assetUrls: new Map(), byId: () => el as unknown as Node, anims: () => [] });
    ext.sync(100, true, 1, false);
    expect(el.paused).toBe(true);
    live.events.push([200, "media", { epoch: 0, id: 4, k: "play", ct: 0, p: false, r: 1 }]);
    ext.sync(1200, true, 1, false);
    expect(el.currentTime).toBeCloseTo(1);
    expect(el.paused).toBe(false);
  });
});
