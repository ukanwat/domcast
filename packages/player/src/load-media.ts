import type { create as createMedia } from "./media";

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
