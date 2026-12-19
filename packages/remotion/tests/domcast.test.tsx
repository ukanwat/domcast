import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DomcastPlayer, FrameContext, PlayerOptions } from "@domcast/player";

// Track Remotion mock state and ordered lifecycle events
const events: string[] = [];
let mockFrame = 0;
let mockFps = 60;
let nextHandle = 1;
const openHandles = new Set<number>();

const mockDelayRender = vi.fn((label?: string) => {
  const h = nextHandle++;
  openHandles.add(h);
  events.push(`delayRender:${h}:${label ?? ""}`);
  return h;
});
const mockContinueRender = vi.fn((handle: number) => {
  openHandles.delete(handle);
  events.push(`continueRender:${handle}`);
});
const mockCancelRender = vi.fn((err: unknown) => {
  events.push(`cancelRender:${String(err)}`);
});

vi.mock("remotion", () => ({
  useCurrentFrame: () => mockFrame,
  useVideoConfig: () => ({ fps: mockFps, width: 1920, height: 1080, durationInFrames: 360, id: "Demo" }),
  delayRender: (label?: string) => mockDelayRender(label),
  continueRender: (handle: number) => mockContinueRender(handle),
  cancelRender: (err: unknown) => mockCancelRender(err),
}));

// Controlled mock player with inspectable iframe fonts.ready promise
let fontsReadyResolve: (() => void) | null = null;
let lastInjectedCss: string | null = null;
const disposeCss = vi.fn(() => {
  events.push("disposeCSS");
});
const disposeFrame = vi.fn(() => {
  events.push("disposeFrame");
});
const destroyPlayer = vi.fn(() => {
  events.push("destroy");
});
let frameListener: ((ms: number, ctx: FrameContext) => void) | null = null;
const seekCalls: number[] = [];
const mockCreatePlayer = vi.fn(
  async (container: HTMLElement, _opts: PlayerOptions): Promise<DomcastPlayer> => {
    const iframe = document.createElement("iframe");
    container.appendChild(iframe);

    const fontsReady = new Promise<void>((resolve) => {
      fontsReadyResolve = () => {
        events.push("fontsReady");
        resolve();
      };
    });
    Object.defineProperty(iframe.contentDocument!, "fonts", {
      configurable: true,
      value: { ready: fontsReady },
    });

    return {
      seek: vi.fn(async (ms: number) => {
        seekCalls.push(ms);
        events.push(`seek:${ms}`);
        frameListener?.(ms, {
          ms,
          doc: iframe.contentDocument!,
          byId: () => null,
          query: () => null,
          rect: () => null,
          cursor: () => ({ x: 0, y: 0, screen: { x: 0, y: 0 }, down: false, clicking: false }),
        });
      }),
      play: vi.fn(),
      pause: vi.fn(),
      playUntil: vi.fn(async () => {}),
      setRate: vi.fn(),
      rect: vi.fn(() => null),
      cursor: vi.fn(() => ({ x: 0, y: 0, screen: { x: 0, y: 0 }, down: false, clicking: false })),
      injectCSS: vi.fn((css: string) => {
        lastInjectedCss = css;
        events.push(`injectCSS:${css}`);
        return disposeCss;
      }),
      onFrame: vi.fn((fn: (ms: number, ctx: FrameContext) => void) => {
        frameListener = fn;
        events.push("onFrame:register");
        return disposeFrame;
      }),
      setCopyMode: vi.fn(),
      search: vi.fn(() => []),
      on: vi.fn(() => () => {}),
      meta: vi.fn(() => ({
        durationMs: 6000,
        viewport: { w: 1280, h: 720, dpr: 1 },
        colorScheme: "light" as const,
        title: "Test",
        url: "https://example.test",
        pages: [],
        clicks: [],
        markers: [],
        hasAudio: false,
      })),
      destroy: destroyPlayer,
    };
  },
);

vi.mock("@domcast/player", () => ({
  createPlayer: (container: HTMLElement, opts: PlayerOptions) => mockCreatePlayer(container, opts),
}));

import { Domcast } from "../src";

async function flushMicrotasks(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
  }
}

describe("@domcast/remotion <Domcast>", () => {
  let host: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;
    events.length = 0;
    seekCalls.length = 0;
    openHandles.clear();
    nextHandle = 1;
    mockFrame = 0;
    mockFps = 60;
    fontsReadyResolve = null;
    lastInjectedCss = null;
    frameListener = null;
    vi.clearAllMocks();

    host = document.createElement("div");
    document.body.appendChild(host);
    root = createRoot(host);
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    host.remove();
  });

  it("synchronizes delayRender -> seek(targetMs) -> fonts.ready -> continueRender with injectCSS and onFrame", async () => {
    mockFrame = 30;
    mockFps = 60;
    const onReady = vi.fn();
    const onFrame = vi.fn();

    await act(async () => {
      root.render(
        <Domcast
          src="/demo.dcast"
          startMs={1000}
          playbackRate={2}
          injectCSS=".pro { scale: 1.05; }"
          onFrame={onFrame}
          onReady={onReady}
        />,
      );
      await flushMicrotasks();
    });

    // Target ms = 1000 + (30/60) * 1000 * 2 = 2000ms
    expect(seekCalls).toEqual([2000]);
    expect(lastInjectedCss).toBe(".pro { scale: 1.05; }");
    expect(onFrame).toHaveBeenCalledTimes(1);
    expect(onFrame.mock.calls[0][0]).toBe(2000);

    // Handle MUST still be open while iframe fonts.ready is pending!
    expect(openHandles.size).toBe(1);
    expect(mockContinueRender).not.toHaveBeenCalled();

    // Resolve fonts.ready -> continueRender fires strictly afterward
    await act(async () => {
      fontsReadyResolve?.();
      await flushMicrotasks();
    });

    expect(openHandles.size).toBe(0);
    expect(mockContinueRender).toHaveBeenCalledTimes(1);
    expect(onReady).toHaveBeenCalledTimes(1);

    const delayIdx = events.findIndex((e) => e.startsWith("delayRender:"));
    const cssIdx = events.indexOf("injectCSS:.pro { scale: 1.05; }");
    const seekIdx = events.indexOf("seek:2000");
    const fontsIdx = events.indexOf("fontsReady");
    const contIdx = events.findIndex((e) => e.startsWith("continueRender:"));

    expect(delayIdx).toBeGreaterThanOrEqual(0);
    expect(cssIdx).toBeGreaterThan(delayIdx);
    expect(seekIdx).toBeGreaterThan(cssIdx);
    expect(fontsIdx).toBeGreaterThan(seekIdx);
    expect(contIdx).toBeGreaterThan(fontsIdx);
  });

  it("re-seeks cleanly per frame change using a fresh delayRender/continueRender handle", async () => {
    const onFrame = vi.fn();

    await act(async () => {
      root.render(<Domcast src="/demo.dcast" onFrame={onFrame} />);
      await flushMicrotasks();
    });
    await act(async () => {
      fontsReadyResolve?.();
      await flushMicrotasks();
    });
    expect(seekCalls).toEqual([0]);
    expect(mockDelayRender).toHaveBeenCalledTimes(1);
    expect(mockContinueRender).toHaveBeenCalledTimes(1);

    // Advance frame to 60 @ 60fps -> 1000ms
    mockFrame = 60;
    await act(async () => {
      root.render(<Domcast src="/demo.dcast" onFrame={onFrame} />);
      await flushMicrotasks();
    });

    expect(seekCalls).toEqual([0, 1000]);
    expect(mockDelayRender).toHaveBeenCalledTimes(2);
    expect(mockContinueRender).toHaveBeenCalledTimes(2);
    expect(openHandles.size).toBe(0);
    expect(onFrame).toHaveBeenLastCalledWith(1000, expect.objectContaining({ ms: 1000 }));
  });

  it("updates injectCSS on prop change and cleans up CSS, onFrame, player, and open handles on unmount", async () => {
    await act(async () => {
      root.render(<Domcast src="/demo.dcast" injectCSS=".a { color: red; }" />);
      await flushMicrotasks();
    });
    await act(async () => {
      fontsReadyResolve?.();
      await flushMicrotasks();
    });

    await act(async () => {
      root.render(<Domcast src="/demo.dcast" injectCSS=".b { color: blue; }" />);
      await flushMicrotasks();
    });

    expect(disposeCss).toHaveBeenCalledTimes(1);
    expect(lastInjectedCss).toBe(".b { color: blue; }");

    // Trigger a frame seek that stays open if fonts pending, then unmount
    mockFrame = 15;
    await act(async () => {
      root.render(<Domcast src="/demo.dcast" injectCSS=".b { color: blue; }" />);
      await flushMicrotasks();
    });

    await act(async () => {
      root.unmount();
    });

    expect(openHandles.size).toBe(0);
    expect(disposeFrame).toHaveBeenCalledTimes(1);
    expect(disposeCss).toHaveBeenCalledTimes(2);
    expect(destroyPlayer).toHaveBeenCalledTimes(1);
    // Recreate empty root so afterEach unmount is clean
    root = createRoot(host);
  });

  it("cancels render and invokes onError when createPlayer rejects", async () => {
    const boom = new Error("bad dcast");
    mockCreatePlayer.mockRejectedValueOnce(boom);
    const onError = vi.fn();

    await act(async () => {
      root.render(<Domcast src="/broken.dcast" onError={onError} />);
      await flushMicrotasks();
    });

    expect(onError).toHaveBeenCalledWith(boom);
    expect(mockCancelRender).toHaveBeenCalledWith(boom);
  });

  it("releases open delayRender handle if unmounted while createPlayer is still pending", async () => {
    let resolveCreate: ((p: DomcastPlayer) => void) | null = null;
    mockCreatePlayer.mockImplementationOnce(
      () => new Promise<DomcastPlayer>((resolve) => { resolveCreate = resolve; }),
    );

    await act(async () => {
      root.render(<Domcast src="/slow.dcast" />);
      await flushMicrotasks();
    });
    expect(openHandles.size).toBe(1);

    await act(async () => {
      root.unmount();
    });
    expect(openHandles.size).toBe(0);

    const lateDestroy = vi.fn();
    await act(async () => {
      resolveCreate?.({
        destroy: lateDestroy,
      } as unknown as DomcastPlayer);
      await flushMicrotasks();
    });
    expect(lateDestroy).toHaveBeenCalledTimes(1);
    root = createRoot(host);
  });
});
