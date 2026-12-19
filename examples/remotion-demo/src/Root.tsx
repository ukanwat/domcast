import { Composition } from "remotion";
import { DemoVideo, type DemoVideoProps } from "./DemoVideo";

const defaultProps: DemoVideoProps = {
  src: "app.dcast",
  title: "Ship crisp product demos",
  subtitle: "Recorded as DOM, rendered at 60fps.",
  focusSelector: ".pricing-card.pro",
};

export const RemotionRoot = () => (
  <Composition
    id="DemoVideo"
    component={DemoVideo}
    durationInFrames={360}
    fps={60}
    width={1920}
    height={1080}
    defaultProps={defaultProps}
  />
);
