import { useCallback, useRef } from "react";
import {
  AbsoluteFill,
  Sequence,
  interpolate,
  spring,
  staticFile,
  useCurrentFrame,
  useVideoConfig,
} from "remotion";
import { Domcast } from "@domcast/remotion";

export interface DemoVideoProps {
  src: string;
  title: string;
  subtitle: string;
  focusSelector: string;
}

const HIGHLIGHT_CSS = `
  [data-dc-card] {
    transition: transform 350ms cubic-bezier(.2, .8, .2, 1), box-shadow 350ms ease, opacity 260ms ease;
  }
  [data-dc-card][data-featured] {
    transform: scale(1.045);
    box-shadow: 0 24px 60px rgba(37, 99, 235, 0.35);
    position: relative;
    z-index: 10;
  }
`;

export const DemoVideo = ({ src, title, subtitle, focusSelector }: DemoVideoProps) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();
  const cameraRef = useRef<HTMLDivElement>(null);

  const zoomIn = spring({ frame: frame - fps * 1.6, fps, config: { damping: 18, stiffness: 120 } });
  const zoomOut = spring({ frame: frame - fps * 4.4, fps, config: { damping: 20, stiffness: 110 } });
  const zoomProgress = Math.max(0, Math.min(1, zoomIn - zoomOut));
  const scale = interpolate(zoomProgress, [0, 1], [1, 1.32]);

  const titleOpacity = interpolate(frame, [0, 18, fps * 1.3, fps * 1.7], [0, 1, 1, 0], {
    extrapolateLeft: "clamp",
    extrapolateRight: "clamp",
  });

  const handleFrame = useCallback(
    (ms: number, ctx: { query: (sel: string) => Element | null; rect: (sel: string) => { visible: boolean; screen: { x: number; y: number; w: number; h: number } } | null }) => {
      const card = ctx.query(focusSelector);
      if (card) {
        card.setAttribute("data-dc-card", "");
        if (ms >= 1600 && ms <= 4400) {
          card.setAttribute("data-featured", "");
        } else {
          card.removeAttribute("data-featured");
        }
      }

      const camera = cameraRef.current;
      if (!camera) return;
      const target = ctx.rect(focusSelector);
      if (target && target.visible) {
        const cx = target.screen.x + target.screen.w / 2;
        const cy = target.screen.y + target.screen.h / 2;
        camera.style.transformOrigin = `${cx}px ${cy}px`;
      }
      camera.style.transform = `scale(${scale.toFixed(4)})`;
    },
    [focusSelector, scale],
  );

  return (
    <AbsoluteFill style={{ backgroundColor: "#0b0d12", fontFamily: "system-ui, -apple-system, sans-serif" }}>
      <div ref={cameraRef} style={{ width: "100%", height: "100%", willChange: "transform" }}>
        <Domcast
          src={staticFile(src)}
          injectCSS={HIGHLIGHT_CSS}
          onFrame={handleFrame}
        />
      </div>

      <Sequence from={0} durationInFrames={Math.round(fps * 1.8)}>
        <AbsoluteFill
          style={{
            justifyContent: "center",
            alignItems: "center",
            background: "rgba(11, 13, 18, 0.72)",
            opacity: titleOpacity,
          }}
        >
          <div style={{ textAlign: "center", color: "#f8fafc", maxWidth: 960, padding: 32 }}>
            <h1 style={{ margin: 0, fontSize: 68, fontWeight: 700, letterSpacing: "-0.03em" }}>{title}</h1>
            <p style={{ margin: "16px 0 0", fontSize: 28, color: "#94a3b8" }}>{subtitle}</p>
          </div>
        </AbsoluteFill>
      </Sequence>
    </AbsoluteFill>
  );
};
