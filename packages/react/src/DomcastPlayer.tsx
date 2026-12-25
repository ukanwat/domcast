import { useEffect, useRef, type CSSProperties, type ReactNode } from "react";
import type { DomcastPlayer as Player, FrameContext, PlayerSource, StepDetail } from "@domcast/player";
import {
  useDomcast,
  type UseDomcastOptions,
  type UseDomcastResult,
} from "./useDomcast";

export interface DomcastPlayerProps extends UseDomcastOptions {
  src: PlayerSource | null | undefined;
  className?: string;
  style?: CSSProperties;
  injectCSS?: string;
  onFrame?: (ms: number, ctx: FrameContext) => void;
  /** Click-through: it waits before each recorded click, with a bar of Back and Next under the
   *  replay, as `<domcast-player steps>` does. (`autoplay` then has no effect.) */
  steps?: boolean;
  /** With `steps`: it now waits at a step. */
  onStep?: (step: StepDetail) => void;
  /** With `steps`: the end was reached. */
  onFinish?: (end: { count: number }) => void;
  children?: ReactNode | ((state: UseDomcastResult) => ReactNode);
}

type Steps = { attachSteps(el: HTMLElement, player: Player, stage: HTMLElement): () => void };

/**
 * Convenience React component wrapping `useDomcast(src, opts)`.
 * Supports render-prop children so tooltips, hotspots, and spotlights can
 * read live `rect()`, `cursor`, and `activeMarker` coordinates directly.
 */
export function DomcastPlayer({
  src,
  className,
  style,
  injectCSS,
  onFrame,
  steps = false,
  onStep,
  onFinish,
  children,
  ...opts
}: DomcastPlayerProps) {
  const state = useDomcast(src, steps ? { ...opts, autoplay: false } : opts);
  const { player } = state;

  // The player's stage is its only child React knows of; the step bar is added after it.
  const frameRef = useRef<HTMLDivElement>(null);
  const on = useRef({ onStep, onFinish, onError: opts.onError });
  on.current = { onStep, onFinish, onError: opts.onError };

  useEffect(() => {
    const el = frameRef.current;
    if (!player || !steps || !el) return;
    const step = (e: Event) => on.current.onStep?.((e as CustomEvent).detail);
    const finish = (e: Event) => on.current.onFinish?.((e as CustomEvent).detail);
    el.addEventListener("step", step);
    el.addEventListener("finish", finish);
    let undo: (() => void) | undefined;
    let gone = false;
    import("@domcast/player/steps").then(
      () => {
        const { domcastSteps } = globalThis as unknown as { domcastSteps: Steps };
        if (!gone) undo = domcastSteps.attachSteps(el, player, el.firstElementChild as HTMLElement);
      },
      (err) => {
        console.error("domcast: steps not loaded (no click-through)", err);
        on.current.onError?.(err);
      },
    );
    return () => {
      gone = true;
      undo?.();
      el.removeEventListener("step", step);
      el.removeEventListener("finish", finish);
    };
  }, [player, steps]);

  const onFrameRef = useRef(onFrame);
  onFrameRef.current = onFrame;

  useEffect(() => {
    if (!player || !injectCSS) return;
    return player.injectCSS(injectCSS);
  }, [player, injectCSS]);

  useEffect(() => {
    if (!player || !onFrame) return;
    return player.onFrame((ms, ctx) => {
      onFrameRef.current?.(ms, ctx);
    });
  }, [player, Boolean(onFrame)]);

  return (
    <div
      className={className}
      style={{
        position: "relative",
        width: "100%",
        height: "100%",
        ...style,
      }}
    >
      <div ref={frameRef} style={{ display: "flex", flexDirection: "column", width: "100%", height: "100%" }}>
        <div
          ref={state.ref}
          style={{
            position: "relative",
            width: "100%",
            height: "100%",
            minHeight: 0,
          }}
        />
      </div>
      {typeof children === "function" ? children(state) : children}
    </div>
  );
}
