/**
 * Compact CSS selector, accessible label, hover chain, and active element helpers
 * for rich pointer (`ptr`) and marker (`mark`) events.
 */

import type { NodeRegistry } from "./registry.js";

function escapeIdent(raw: string): string {
  if (typeof CSS !== "undefined" && typeof CSS.escape === "function") {
    return CSS.escape(raw);
  }
  return raw.replace(/([^a-zA-Z0-9_-])/g, "\\$1");
}

function escapeAttrValue(raw: string): string {
  return raw.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
}

/**
 * Generates a concise, readable, reasonably unique CSS selector for an Element.
 */
export function buildSelector(el: Element): string {
  const tag = el.localName.toLowerCase();

  if (el.id) {
    const idSel = `#${escapeIdent(el.id)}`;
    try {
      const root = el.getRootNode() as Document | ShadowRoot;
      if (root.querySelectorAll && root.querySelectorAll(idSel).length === 1) {
        return idSel;
      }
    } catch {
      return idSel;
    }
  }

  for (const attr of ["data-testid", "data-test", "data-cy", "name"]) {
    const val = el.getAttribute(attr);
    if (val && val.length <= 64) {
      const sel = `${tag}[${attr}="${escapeAttrValue(val)}"]`;
      try {
        const root = el.getRootNode() as Document | ShadowRoot;
        if (root.querySelectorAll && root.querySelectorAll(sel).length === 1) {
          return sel;
        }
      } catch {
        return sel;
      }
    }
  }

  const parts: string[] = [];
  let cur: Element | null = el;
  let depth = 0;

  while (cur && depth < 5) {
    const curTag = cur.localName.toLowerCase();
    if (curTag === "html" || curTag === "body") {
      parts.unshift(curTag);
      break;
    }
    if (cur.id) {
      parts.unshift(`#${escapeIdent(cur.id)}`);
      break;
    }

    let part = curTag;
    const parent: Element | null = cur.parentElement;
    if (parent) {
      let sameTagCount = 0;
      let nth = 0;
      const children = parent.children;
      for (let i = 0; i < children.length; i++) {
        const sib = children[i]!;
        if (sib.localName.toLowerCase() === curTag) {
          sameTagCount++;
          if (sib === cur) nth = sameTagCount;
        }
      }
      if (sameTagCount > 1 && nth > 0) {
        part += `:nth-of-type(${nth})`;
      }
    }

    parts.unshift(part);
    cur = parent;
    depth++;
  }

  return parts.join(" > ");
}

/**
 * Extracts a short human-readable accessible label for an Element (max 64 chars).
 */
export function getAccessibleLabel(el: Element): string | undefined {
  const ariaLabel = el.getAttribute("aria-label")?.trim();
  if (ariaLabel) return truncate(ariaLabel, 64);

  const labelledBy = el.getAttribute("aria-labelledby")?.trim();
  if (labelledBy) {
    const root = el.getRootNode() as Document | ShadowRoot;
    const texts: string[] = [];
    for (const id of labelledBy.split(/\s+/)) {
      const ref =
        typeof (root as Document).getElementById === "function"
          ? (root as Document).getElementById(id)
          : root.querySelector(`#${escapeIdent(id)}`);
      const t = ref?.textContent?.trim();
      if (t) texts.push(t);
    }
    if (texts.length > 0) return truncate(texts.join(" "), 64);
  }

  const tag = el.localName.toLowerCase();
  if ((tag === "input" || tag === "select" || tag === "textarea") && el.id) {
    const doc = el.ownerDocument;
    const labelEl = doc?.querySelector(`label[for="${escapeAttrValue(el.id)}"]`);
    const t = labelEl?.textContent?.trim();
    if (t) return truncate(t, 64);
  }

  if (tag === "img") {
    const alt = el.getAttribute("alt")?.trim();
    if (alt) return truncate(alt, 64);
  }

  const title = el.getAttribute("title")?.trim();
  if (title) return truncate(title, 64);

  const text = (el.textContent || "").replace(/\s+/g, " ").trim();
  if (text) return truncate(text, 64);

  return undefined;
}

function truncate(str: string, maxLen: number): string {
  if (str.length <= maxLen) return str;
  return str.slice(0, maxLen - 1) + "…";
}

/**
 * Walks from `target` upward across ShadowRoot boundaries to collect
 * the chain of hovered element node IDs (for virtual `.dc-hover` replay).
 */
export function getHoverChainIds(
  target: Element | null,
  registry: NodeRegistry
): number[] {
  const chain: number[] = [];
  let cur: Element | null = target;
  let guard = 0;

  while (cur && guard < 64) {
    const id = registry.getId(cur);
    if (id !== undefined) chain.push(id);
    if (cur.parentElement) {
      cur = cur.parentElement;
    } else {
      const root = cur.getRootNode();
      if (root && (root as ShadowRoot).host) {
        cur = (root as ShadowRoot).host;
      } else {
        break;
      }
    }
    guard++;
  }

  return chain;
}

/**
 * Finds the deepest focused element (piercing open ShadowRoots) and returns its node ID.
 */
export function getDeepActiveElementId(
  doc: Document,
  registry: NodeRegistry
): number | undefined {
  let active: Element | null = doc.activeElement;
  let guard = 0;
  while (active && guard < 32) {
    const sr = (active as Element & { shadowRoot?: ShadowRoot | null }).shadowRoot;
    if (sr && sr.activeElement) {
      active = sr.activeElement;
    } else {
      break;
    }
    guard++;
  }
  if (!active || active === doc.body || active === doc.documentElement) {
    return undefined;
  }
  return registry.getId(active);
}
