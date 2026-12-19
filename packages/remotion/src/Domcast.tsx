import { useEffect, useRef, useState, type CSSProperties } from "react";
import {
  cancelRender,
  continueRender,
  delayRender,
  useCurrentFrame,
  useVideoConfig,
} from "remotion";
import {
  createPlayer,
  type DomcastPlayer,
  type FitMode,
  type FrameContext,
  type PlayerSource,
} from "@domcast/player";

export interface DomcastProps {
  src: PlayerSource;
  fit?: FitMode;
  copyMode?: boolean;
  syncAnimations?: boolean;
  startMs?: number;
  playbackRate?: number;
  injectCSS?: string;
  onFrame?: (ms: number, ctx: FrameContext) => void;
  style?: CSSProperties;
  className?: string;
  onReady?: (player: DomcastPlayer) => void;
  onError?: (err: unknown) => void;
}

async function waitForIframeFonts(container: HTMLElement | null): Promise<void> {
  if (!container) return;
  const iframe = container.querySelector("iframe");
  const fonts = iframe?.contentDocument?.fonts;
  if (fonts && typeof fonts.ready?.then === "function") {
    await fonts.ready;
  }
}

/**
 * Deterministic Remotion wrapper around `@domcast/player`.
 * Synchronizes every frame with `delayRender()` -> `player.seek(ms)` ->
 * `iframeDoc.fonts.ready` -> `continueRender()` so headless renders never
 * capture stale or fallback-font frames.
 */
export function Domcast({
  src,
  fit = "contain",
  copyMode = false,
  syncAnimations = true,
  startMs = 0,
  playbackRate = 1,
  injectCSS,
  onFrame,
  style,
  className,
  onReady,
  onError,
}: DomcastProps) {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();

  const containerRef = useRef<HTMLDivElement>(null);
  const playerRef = useRef<DomcastPlayer | null>(null);
  const disposeCssRef = useRef<(() => void) | null>(null);
  const disposeFrameRef = useRef<(() => void) | null>(null);
  const appliedCssRef = useRef<string | undefined>(undefined);
  const lastInitMsRef = useRef<number | null>(null);

  const onFrameRef = useRef(onFrame);
  onFrameRef.current = onFrame;
  const onReadyRef = useRef(onReady);
  onReadyRef.current = onReady;
  const onErrorRef = useRef(onError);
  onErrorRef.current = onError;
  const injectCssRef = useRef(injectCSS);
  injectCssRef.current = injectCSS;

  const targetMs = Math.max(0, startMs + (frame / fps) * 1000 * playbackRate);
  const targetMsRef = useRef(targetMs);
  targetMsRef.current = targetMs;

  const [player, setPlayer] = useState<DomcastPlayer | null>(null);

  // Initialize player when source or structural options change
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    let cancelled = false;
    let handle: number | null = delayRender("Initializing @domcast/remotion player");

    const release = () => {
      if (handle !== null) {
        const h = handle;
        handle = null;
        continueRender(h);
      }
    };

    const cleanupPlayer = (target: DomcastPlayer | null) => {
      disposeFrameRef.current?.();
      disposeFrameRef.current = null;
      disposeCssRef.current?.();
      disposeCssRef.current = null;
      appliedCssRef.current = undefined;
      if (target) target.destroy();
    };

    (async () => {
      let created: DomcastPlayer | null = null;
      try {
        created = await createPlayer(container, {
          src,
          fit,
          copyMode,
          syncAnimations,
        });

        if (cancelled) {
          created.destroy();
          release();
          return;
        }

        // Attach CSS & frame hook before the initial seek so frame 0 is fully styled.
        const initialCss = injectCssRef.current;
        if (initialCss) {
          disposeCssRef.current = created.injectCSS(initialCss);
          appliedCssRef.current = initialCss;
        } else {
          appliedCssRef.current = undefined;
        }

        disposeFrameRef.current = created.onFrame((ms, ctx) => {
          onFrameRef.current?.(ms, ctx);
        });

        const initMs = targetMsRef.current;
        await created.seek(initMs);
        if (cancelled) {
          cleanupPlayer(created);
          release();
          return;
        }

        await waitForIframeFonts(container);
        if (cancelled) {
          cleanupPlayer(created);
          release();
          return;
        }

        playerRef.current = created;
        lastInitMsRef.current = initMs;
        setPlayer(created);
        onReadyRef.current?.(created);
        release();
      } catch (err) {
        if (!cancelled) {
          handle = null;
          onErrorRef.current?.(err);
          cancelRender(err);
        } else {
          if (created) cleanupPlayer(created);
          release();
        }
      }
    })();

    return () => {
      cancelled = true;
      lastInitMsRef.current = null;
      const current = playerRef.current;
      playerRef.current = null;
      cleanupPlayer(current);
      setPlayer(null);
      release();
    };
  }, [src, fit, copyMode, syncAnimations]);

  // Keep injected CSS in sync when prop updates after mount
  useEffect(() => {
    if (!player) return;
    if (appliedCssRef.current === injectCSS) return;

    disposeCssRef.current?.();
    disposeCssRef.current = null;
    if (injectCSS) {
      disposeCssRef.current = player.injectCSS(injectCSS);
    }
    appliedCssRef.current = injectCSS;
  }, [player, injectCSS]);

  // Re-seek deterministically on every frame / targetMs change
  useEffect(() => {
    if (!player) return;
    if (lastInitMsRef.current === targetMs) {
      lastInitMsRef.current = null;
      return;
    }
    lastInitMsRef.current = null;

    let cancelled = false;
    let handle: number | null = delayRender(`Seeking @domcast/remotion to ${targetMs}ms`);

    const release = () => {
      if (handle !== null) {
        const h = handle;
        handle = null;
        continueRender(h);
      }
    };

    (async () => {
      try {
        await player.seek(targetMs);
        if (cancelled) {
          release();
          return;
        }
        await waitForIframeFonts(containerRef.current);
        release();
      } catch (err) {
        if (!cancelled) {
          handle = null;
          onErrorRef.current?.(err);
          cancelRender(err);
        } else {
          release();
        }
      }
    })();

    return () => {
      cancelled = true;
      release();
    };
  }, [player, targetMs]);

  return (
    <div
      ref={containerRef}
      className={className}
      style={{
        position: "relative",
        width: "100%",
        height: "100%",
        ...style,
      }}
    />
  );
}
