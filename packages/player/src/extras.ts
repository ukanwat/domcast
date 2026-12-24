/**
 * `@domcast/player/extras`: optional add-ons that attach to a player through its general hooks
 * (`doc()`, `on("time")`, `rect()`, the `transform` option), so the core bundle pays nothing.
 *
 * - `annotations(player)`: the annotations track and an event when playback passes each one.
 * - `retarget({ viewport, colorScheme })`: EXPERIMENTAL replay at another viewport / theme, as a
 *   `transform` for `createPlayer`; `retargetCursor(player)` maps the cursor onto the reflowed
 *   layout through the `ptr` events' element-relative `tx`/`ty`.
 * - `documentJson(bytes)`: a file's document as its JSON text, whichever way it is stored.
 */
import { readSection } from "./decode";
import type { CursorState, DcastAnnotation, DcastDocument, DomcastPlayer, PtrPayload } from "./types";

/** The document of a `.dcast` file (SCHEMA.md §2) as JSON text, exactly as its writer had it. */
export async function documentJson(bytes: ArrayBuffer | Uint8Array): Promise<string> {
  return (await readSection(bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes))).json;
}

export interface AnnotationsTrack {
  /** All annotations sorted by `t` (copies). */
  list(): DcastAnnotation[];
  /** Called once for each annotation whose `t` playback passes (seeks emit nothing, like
   *  markers). Returns an unsubscribe function. */
  on(fn: (a: DcastAnnotation) => void): () => void;
  /** Stops listening to the player. */
  dispose(): void;
}

export function annotations(player: DomcastPlayer): AnnotationsTrack {
  const anns = [...(player.doc().annotations || [])].sort((a, b) => a.t - b.t);
  const fns = new Set<(a: DcastAnnotation) => void>();
  const off = player.on("time", ({ ms, durationMs, from }) => {
    if (from === undefined || fns.size === 0) return;
    // Playback covers [from, ms); a loop wraps to [0, ms); the end of the recording is inclusive.
    const lo = ms < from ? 0 : from;
    for (const a of anns) {
      if (a.t >= lo && (a.t < ms || (ms >= durationMs && a.t <= ms))) {
        for (const fn of fns) fn({ ...a });
      }
    }
  });
  return {
    list: () => anns.map((a) => ({ ...a })),
    on: (fn) => {
      fns.add(fn);
      return () => {
        fns.delete(fn);
      };
    },
    dispose: () => {
      off();
      fns.clear();
    },
  };
}

export interface RetargetOptions {
  viewport?: { w: number; h: number };
  colorScheme?: "light" | "dark";
}

/**
 * EXPERIMENTAL. A document transform that replays the recording as if it had been recorded at
 * another viewport and/or color-scheme preference: the recording's viewport (meta, top-level
 * keyframes, `vp` events) and color scheme (meta, top-level keyframes) are replaced, so the
 * player lays the page out live at the new size and evaluates `prefers-color-scheme` for the
 * new scheme. Approximate: recorded scroll offsets are applied as-is; the raw cursor keeps
 * recorded coordinates (use `retargetCursor`); canvas/video bitmaps keep their pixels.
 * Same rewrite as the CLI's `export --viewport/--theme` (`domcast_format::retarget_document`).
 */
export function retarget(opts: RetargetOptions): (doc: DcastDocument) => DcastDocument {
  return (doc) => {
    const vp = <T extends { w: number; h: number }>(v: T): T =>
      opts.viewport ? { ...v, w: opts.viewport.w, h: opts.viewport.h } : v;
    const scheme = opts.colorScheme;
    return {
      ...doc,
      meta: { ...doc.meta, viewport: vp(doc.meta.viewport), colorScheme: scheme || doc.meta.colorScheme },
      events: doc.events.map((ev) => {
        const [t, code, payload] = ev;
        if (code === "kf") {
          const frame = { ...payload.frame, vp: vp(payload.frame.vp) };
          if (scheme) frame.colorScheme = scheme;
          return [t, code, { ...payload, frame }];
        }
        if (code === "vp") return [t, code, vp(payload)];
        return ev;
      }) as DcastDocument["events"],
    };
  };
}

/**
 * The player's cursor, re-derived for a reflowed layout: when the latest pointer event at the
 * current time names a target node with element-relative `tx`/`ty`, the cursor sits at that
 * point of the element's current box; otherwise it is the recorded position.
 */
export function retargetCursor(player: DomcastPlayer): { cursor(): CursorState; dispose(): void } {
  const ptrs = player
    .doc()
    .events.filter((e) => e[1] === "ptr")
    .map((e) => [e[0], e[2]] as [number, PtrPayload]);
  let now = 0;
  const off = player.on("time", ({ ms }) => {
    now = ms;
  });
  return {
    cursor: () => {
      const c = player.cursor();
      let last: PtrPayload | undefined;
      for (const [t, p] of ptrs) {
        if (t > now) break;
        last = p;
      }
      if (!last || last.id === undefined || last.tx === undefined) return c;
      const r = player.rect(last.id);
      if (!r) return c;
      const x = r.x + last.tx * r.w;
      const y = r.y + (last.ty ?? 0) * r.h;
      const k = r.w > 0 ? r.screen.w / r.w : 1;
      return { ...c, x, y, screen: { x: r.screen.x + (x - r.x) * k, y: r.screen.y + (y - r.y) * k } };
    },
    dispose: off,
  };
}
