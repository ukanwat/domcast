import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  CursorState,
  DomcastPlayer,
  PlayerEventMap,
  PlayerMeta,
  PlayerOptions,
  RectResult,
} from "@domcast/player";

interface MockPlayerHandle {
  player: DomcastPlayer;
  emit: <K extends keyof PlayerEventMap>(event: K, payload: PlayerEventMap[K]) => void;
  setCursor: (c: CursorState) => void;
  destroySpy: ReturnType<typeof vi.fn>;
  seekSpy: ReturnType<typeof vi.fn>;
  playSpy: ReturnType<typeof vi.fn>;
  pauseSpy: ReturnType<typeof vi.fn>;
  setCopyModeSpy: ReturnType<typeof vi.fn>;
  setRateSpy: ReturnType<typeof vi.fn>;
  rectSpy: ReturnType<typeof vi.fn>;
  injectCssSpy: ReturnType<typeof vi.fn>;
  onFrameSpy: ReturnType<typeof vi.fn>;
}

const DEFAULT_META: PlayerMeta = {
  durationMs: 5000,
  viewport: { w: 1280, h: 720, dpr: 1 },
  colorScheme: "light",
  title: "React Demo",
  url: "https://app.test",
  pages: [{ t: 0, url: "https://app.test", title: "React Demo", epoch: 0 }],
  clicks: [],
  markers: [
    { ms: 0, name: "intro", label: "Intro" },
    { ms: 1500, name: "pricing", label: "Pricing" },
    { ms: 3500, name: "checkout", label: "Checkout" },
  ],
  hasAudio: false,
};

function createMockHandle(meta: PlayerMeta = DEFAULT_META): MockPlayerHandle {
  const listeners = new Map<string, Set<(p: unknown) => void>>();
  let currentMs = 0;
  let playing = false;
  let rate = 1;
  let copyMode = false;
  let cursorState: CursorState = {
    x: 10,
    y: 20,
    screen: { x: 5, y: 10 },
    down: false,
    clicking: false,
  };

  const emit = <K extends keyof PlayerEventMap>(event: K, payload: PlayerEventMap[K]) => {
    for (const fn of listeners.get(event) ?? []) {
      fn(payload);
    }
  };

  const destroySpy = vi.fn();
  const seekSpy = vi.fn(async (ms: number) => {
    currentMs = ms;
    emit("time", { ms, durationMs: meta.durationMs });
  });
  const playSpy = vi.fn(() => {
    playing = true;
    emit("state", { playing, ms: currentMs, rate, copyMode });
  });
  const pauseSpy = vi.fn(() => {
    playing = false;
    emit("state", { playing, ms: currentMs, rate, copyMode });
  });
  const setRateSpy = vi.fn((r: number) => {
    rate = r;
    emit("state", { playing, ms: currentMs, rate, copyMode });
  });
  const setCopyModeSpy = vi.fn((enabled: boolean) => {
    copyMode = enabled;
    emit("state", { playing, ms: currentMs, rate, copyMode });
  });
  const rectSpy = vi.fn(
    (sel: string | number): RectResult | null =>
      sel === "#cta"
        ? { x: 100, y: 200, w: 120, h: 40, visible: true, screen: { x: 50, y: 100, w: 60, h: 20 } }
        : null,
  );
  const injectCssSpy = vi.fn(() => vi.fn());
  const onFrameSpy = vi.fn(() => vi.fn());

  const player: DomcastPlayer = {
    seek: seekSpy,
    play: playSpy,
    pause: pauseSpy,
    playUntil: vi.fn(async (ms: number) => {
      await seekSpy(ms);
    }),
    setRate: setRateSpy,
    rect: rectSpy,
    cursor: () => cursorState,
    injectCSS: injectCssSpy,
    onFrame: onFrameSpy,
    setCopyMode: setCopyModeSpy,
    search: vi.fn(() => []),
    on: (event, fn) => {
      let set = listeners.get(event);
      if (!set) {
        set = new Set();
        listeners.set(event, set);
      }
      set.add(fn as (p: unknown) => void);
      return () => set?.delete(fn as (p: unknown) => void);
    },
    meta: () => meta,
    destroy: destroySpy,
  };

  return {
    player,
    emit,
    setCursor: (c) => {
      cursorState = c;
    },
    destroySpy,
    seekSpy,
    playSpy,
    pauseSpy,
    setCopyModeSpy,
    setRateSpy,
    rectSpy,
    injectCssSpy,
    onFrameSpy,
  };
}

let mockFactory: (el: HTMLElement, opts: PlayerOptions) => Promise<DomcastPlayer>;
vi.mock("@domcast/player", () => ({
  createPlayer: (el: HTMLElement, opts: PlayerOptions) => mockFactory(el, opts),
}));

import { DomcastPlayer as DomcastPlayerComponent, useDomcast, type UseDomcastResult } from "../src";

async function flush(ticks = 6) {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
  }
}

describe("@domcast/react useDomcast() and <DomcastPlayer>", () => {
  let host: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;
    host = document.createElement("div");
    document.body.appendChild(host);
    root = createRoot(host);
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    host.remove();
    vi.restoreAllMocks();
  });

  it("mounts, seeks, toggles play/pause, tracks activeMarker, copyMode, rate, rect, and cleans up on unmount", async () => {
    const handle = createMockHandle();
    mockFactory = vi.fn(async () => handle.player);

    let api!: UseDomcastResult;
    function Harness() {
      api = useDomcast("/demo.dcast", { fit: "cover" });
      return <div data-testid="mount" ref={api.ref} />;
    }

    await act(async () => {
      root.render(<Harness />);
      await flush();
    });

    expect(api.ready).toBe(true);
    expect(api.ms).toBe(0);
    expect(api.durationMs).toBe(5000);
    expect(api.playing).toBe(false);
    expect(api.activeMarker?.name).toBe("intro");
    expect(api.rect("#cta")?.screen).toEqual({ x: 50, y: 100, w: 60, h: 20 });

    // Seek past second marker
    handle.setCursor({ x: 80, y: 90, screen: { x: 40, y: 45 }, down: false, clicking: false });
    await act(async () => {
      await api.seek(1800);
    });
    expect(api.ms).toBe(1800);
    expect(api.activeMarker?.name).toBe("pricing");
    expect(api.cursor?.screen).toEqual({ x: 40, y: 45 });

    // Seek past third marker
    await act(async () => {
      await api.seek(4000);
    });
    expect(api.activeMarker?.name).toBe("checkout");

    // Play / pause / rate / copyMode
    await act(async () => {
      api.play();
    });
    expect(api.playing).toBe(true);

    await act(async () => {
      api.setRate(1.5);
      api.setCopyMode(true);
    });
    expect(api.rate).toBe(1.5);
    expect(api.copyMode).toBe(true);

    await act(async () => {
      api.pause();
    });
    expect(api.playing).toBe(false);

    // Unmount cleans up player
    await act(async () => {
      root.unmount();
    });
    expect(handle.destroySpy).toHaveBeenCalledTimes(1);
    root = createRoot(host);
  });

  it("guards against stale async races when src changes before previous load completes", async () => {
    const first = createMockHandle({ ...DEFAULT_META, title: "First" });
    const second = createMockHandle({ ...DEFAULT_META, title: "Second" });
    let resolveFirst!: (p: DomcastPlayer) => void;

    mockFactory = vi.fn((_el, opts) => {
      if (opts.src === "/first.dcast") {
        return new Promise<DomcastPlayer>((resolve) => {
          resolveFirst = resolve;
        });
      }
      return Promise.resolve(second.player);
    });

    let api!: UseDomcastResult;
    function Harness({ src }: { src: string }) {
      api = useDomcast(src);
      return <div ref={api.ref} />;
    }

    await act(async () => {
      root.render(<Harness src="/first.dcast" />);
      await flush();
    });
    expect(api.ready).toBe(false);

    // Switch src BEFORE first finishes loading
    await act(async () => {
      root.render(<Harness src="/second.dcast" />);
      await flush();
    });
    expect(api.ready).toBe(true);
    expect(api.meta?.title).toBe("Second");

    // Now stale first finishes -> must be destroyed immediately, never overwrite second
    await act(async () => {
      resolveFirst(first.player);
      await flush();
    });
    expect(first.destroySpy).toHaveBeenCalledTimes(1);
    expect(second.destroySpy).not.toHaveBeenCalled();
    expect(api.meta?.title).toBe("Second");
  });

  it("renders <DomcastPlayer> with render-prop children, injectCSS, and onFrame", async () => {
    const handle = createMockHandle();
    mockFactory = vi.fn(async () => handle.player);
    const onFrame = vi.fn();

    await act(async () => {
      root.render(
        <DomcastPlayerComponent src="/demo.dcast" injectCSS=".x { opacity: 1; }" onFrame={onFrame}>
          {({ ready, activeMarker }) => (
            <span data-testid="badge">{ready ? activeMarker?.label : "loading"}</span>
          )}
        </DomcastPlayerComponent>,
      );
      await flush();
    });

    expect(host.querySelector("[data-testid='badge']")?.textContent).toBe("Intro");
    expect(handle.injectCssSpy).toHaveBeenCalledWith(".x { opacity: 1; }");
    expect(handle.onFrameSpy).toHaveBeenCalledTimes(1);
  });
});
