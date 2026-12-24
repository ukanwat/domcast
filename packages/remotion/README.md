# @domcast/remotion

`<Domcast>` plays a `.dcast` recording inside a [Remotion](https://www.remotion.dev) composition,
following Remotion's frame clock.

```jsx
import { staticFile } from "remotion";
import { Domcast } from "@domcast/remotion";

export const Demo = () => <Domcast src={staticFile("app.dcast")} startMs={1000} playbackRate={1} />;
```

Each frame waits for the seek and the recording's fonts before Remotion captures it.

A full project: [examples/remotion-demo](https://github.com/ukanwat/domcast/tree/main/examples/remotion-demo).
[domcast](https://github.com/ukanwat/domcast) · MIT
