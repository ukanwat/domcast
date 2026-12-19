import type { TopLayerState } from "./types";

/** The recorded top layer (modal dialogs, popovers): the elements of `prev` not in `next` leave
 *  it, those of `next` enter it; returns the ids now in it. Most files have none: the file player
 *  gets it from media.min.js, which a file with a top layer loads (the live player has it inline). */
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
          if (!el.open) el.showModal();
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
