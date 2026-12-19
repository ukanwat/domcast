import type { create as createMedia } from "./media";
import type { DcastEvent } from "./types";

// Where this script was loaded from (the IIFE build defines it as document.currentScript.src).
let selfUrl = "";
try {
  selfUrl = import.meta.url;
} catch {
  // no script URL (inline): media.min.js must be preloaded or given as `mediaModule`
}

type MediaGlobal = { domcastMedia?: { create: typeof createMedia }; DOMCAST_MEDIA_URL?: string };

/** `media.min.js` (tiles + synced media): already present, or loaded from `url` / next to this script. */
export function loadMedia(url?: string): Promise<MediaGlobal["domcastMedia"]> {
  const g = globalThis as MediaGlobal;
  if (g.domcastMedia) return Promise.resolve(g.domcastMedia);
  return new Promise((resolve) => {
    try {
      const s = document.createElement("script");
      s.src = url || g.DOMCAST_MEDIA_URL || new URL("media.min.js", selfUrl || location.href).href;
      s.onload = s.onerror = () => resolve(g.domcastMedia);
      document.head.appendChild(s);
    } catch {
      resolve(undefined);
    }
  });
}

/** An event the media module plays (pixels, media, sound, recorded animations and transitions,
 *  videos' boxes; in the file player also the top layer and content-visibility boxes, which its
 *  build leaves out: see rare-state.ts): a file loads the module at mount if it has one (or audio
 *  tracks), a stream when one arrives. */
export function needsMedia([, c, p]: DcastEvent): boolean {
  const q = (c === "kf" ? (p as { frame: object }).frame : p) as { trans?: unknown; tr?: unknown; vstyle?: unknown; anims?: unknown; anim?: unknown; topLayer?: unknown; top?: unknown; sizes?: unknown; size?: unknown };
  return /^(tile|can|media|aud)$/.test(c) || !!(q.trans || q.tr || q.vstyle || q.anims || q.anim || (!__LIVE__ && (q.topLayer || q.top || q.sizes || q.size)));
}
