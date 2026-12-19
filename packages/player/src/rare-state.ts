/**
 * Recorded state most files don't have. The file player gets it from media.min.js, which a file
 * that has any loads at mount (`needsMedia`); the live player has it inline.
 */
import type { TopLayerState } from "./types";

/** The recorded top layer (modal dialogs, popovers): the elements of `prev` not in `next` leave
 *  it, those of `next` enter it; returns the ids now in it. */
export function applyTopLayer(prev: Set<number>, next: TopLayerState[], byId: (id: number) => Node | undefined): Set<number> {
  const nextIds = new Set(next.map((t) => t.id));
  for (const oldId of prev) {
    if (!nextIds.has(oldId)) {
      const el = byId(oldId) as (HTMLDialogElement & { hidePopover?: () => void }) | undefined;
      if (!el) continue;
      // Leave the top layer, then keep the recorded `open` attribute (a non-modal show()).
      // close() needs `open`, and removing the attribute alone leaves a modal in the top layer.
      const wasOpen = el.hasAttribute("open");
      try {
        if (el.matches(":modal")) {
          el.setAttribute("open", "");
          el.close();
        }
      } catch {
        // No dialog/:modal support
      }
      if (wasOpen) el.setAttribute("open", "");
      else el.removeAttribute("open");
      try {
        el.hidePopover?.();
      } catch {
        // Not a showing popover
      }
    }
  }
  for (const item of next) {
    const el = byId(item.id) as (HTMLDialogElement & { showPopover?: () => void }) | undefined;
    if (!el) continue;
    if (item.kind === "dialog-modal") {
      try {
        if (typeof el.showModal === "function") {
          // Captured DOM carries open="" (set by showModal), which would leave it non-modal.
          if (el.open && !el.matches(":modal")) el.removeAttribute("open");
          if (!el.open) {
            // showModal() moves the browser's focus into the dialog. Focus is recorded state here
            // (`data-dc-s`), never the viewer's: an inert dialog has nothing to focus. (A sandboxed
            // frame may not take focus anyway: Chrome logs a permissions policy violation.)
            const inert = el.inert;
            el.inert = true;
            try {
              el.showModal();
            } finally {
              el.inert = inert;
            }
          }
        } else {
          el.setAttribute("open", "");
        }
      } catch {
        el.setAttribute("open", "");
      }
    } else {
      try {
        el.showPopover?.();
      } catch {
        // Already showing
      }
    }
  }
  return nextIds;
}

/** A `content-visibility: auto` element has its recorded box (border box, from the engine). Live,
 *  its size depends on whether it was rendered, and on what it last rendered at: state the replay
 *  neither shares (a seek never rendered it) nor should depend on (whether the replay is on screen
 *  decides what renders). So the box is set, not left to rendering. */
export function applySizes(sizes: Map<number, number[] | null>, byId: (id: number) => Node | undefined): void {
  for (const [id, wh] of sizes) {
    const el = byId(id) as HTMLElement | undefined;
    const cs = el?.style && el.ownerDocument.defaultView?.getComputedStyle(el);
    if (!cs) continue;
    for (const [i, d, a, b] of [[0, "width", "left", "right"], [1, "height", "top", "bottom"]] as const) {
      const edge = cs.boxSizing[0] === "b" ? [] : [`padding-${a}`, `padding-${b}`, `border-${a}-width`, `border-${b}-width`];
      const v = wh ? `${Math.max(0, edge.reduce((n, p) => n - parseFloat(cs.getPropertyValue(p)), wh[i]))}px` : "";
      // Setting "" removes it (the element is no longer recorded as content-visibility: auto).
      if (el.style.getPropertyValue(d) !== v) el.style.setProperty(d, v, "important");
    }
  }
}
