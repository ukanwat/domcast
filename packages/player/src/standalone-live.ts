import api from "./standalone";
import { createLivePlayer } from "./live";

// `player.min.js` plus live mode: `<domcast-player src="ws://...">` and `domcast.createLivePlayer`.
const liveApi = { ...api, createLivePlayer };

if (typeof window !== "undefined") {
  (window as unknown as { domcast: typeof liveApi }).domcast = liveApi;
}

export default liveApi;
