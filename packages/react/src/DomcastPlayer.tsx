import { useEffect, useRef, type CSSProperties, type ReactNode } from "react";
import type { FrameContext, PlayerSource } from "@domcast/player";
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
  children?: ReactNode | ((state: UseDomcastResult) => ReactNode);
}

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
  children,
  ...opts
}: DomcastPlayerProps) {
  const state = useDomcast(src, opts);
  const { player } = state;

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
      <div
        ref={state.ref}
        style={{
          position: "relative",
          width: "100%",
          height: "100%",
        }}
      />
      {typeof children === "function" ? children(state) : children}
    </div>
  );
}
