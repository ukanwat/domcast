import type { create as createMedia } from "./media";
import type { attachSteps } from "./steps";
import type { DcastEvent } from "./types";

// Where this script was loaded from (the IIFE build defines it as document.currentScript.src).
let selfUrl = "";
try {
  selfUrl = import.meta.url;
} catch {
  // no script URL (inline): the modules must be preloaded (media.min.js can be given as `mediaModule`)
}

type Modules = { domcastMedia?: { create: typeof createMedia }; domcastSteps?: { attachSteps: typeof attachSteps }; DOMCAST_MEDIA_URL?: string };

/** An optional module's global `key`: already present, or loaded from `url` (`file` next to this
 *  script); undefined if it can't be. */
export function loadModule<K extends "domcastMedia" | "domcastSteps">(key: K, file: string, url?: string): Promise<Modules[K]> {
  const g = globalThis as Modules;
  if (g[key]) return Promise.resolve(g[key]);
  return new Promise((resolve) => {
    try {
      const s = document.createElement("script");
      s.src = url || new URL(file, selfUrl || location.href).href;
      s.onload = s.onerror = () => resolve(g[key]);
      document.head.appendChild(s);
    } catch {
      resolve(undefined);
    }
  });
}

/** `media.min.js` (tiles + synced media). */
export const loadMedia = (url?: string) => loadModule("domcastMedia", "media.min.js", url || (globalThis as Modules).DOMCAST_MEDIA_URL);

/** An event the media module plays (pixels, media, sound, recorded animations and transitions,
 *  videos' boxes; in the file player also the top layer and content-visibility boxes, which its
 *  build leaves out: see rare-state.ts): a file loads the module at mount if it has one (or audio
 *  tracks), a stream when one arrives. */
export function needsMedia([, c, p]: DcastEvent): boolean {
  const q = (c === "kf" ? (p as { frame: object }).frame : p) as { trans?: unknown; tr?: unknown; vstyle?: unknown; anims?: unknown; anim?: unknown; topLayer?: unknown; top?: unknown; sizes?: unknown; size?: unknown };
  return /^(tile|can|media|aud)$/.test(c) || !!(q.trans || q.tr || q.vstyle || q.anims || q.anim || (!__LIVE__ && (q.topLayer || q.top || q.sizes || q.size)));
}
